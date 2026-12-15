-- Headless nvim-dap client. Only the parent process can send commands on stdin.
local data = vim.fn.stdpath("data")
vim.opt.runtimepath:prepend(data .. "/lazy/nvim-dap")
vim.o.modeline = false
vim.o.exrc = false
local dap = require("dap")
dap.set_log_level("ERROR")
-- Pass already resolved paths and arguments literally (no interactive DAP placeholders).
dap.listeners.on_config["dap.expand_variable"] = nil
local mason = data .. "/mason"
local bin = mason .. "/bin/"
local ended, reason, failure, exitCode = false, nil, nil, nil
local stops, output = 0, ""

vim.notify = function(text, level)
	if level == vim.log.levels.ERROR then
		failure = tostring(text)
	end
end
dap.listeners.before.event_stopped.mason = function(_, ev)
	stops, reason = stops + 1, ev.reason
end
dap.listeners.before.event_exited.mason = function(_, ev)
	exitCode = ev.exitCode
end
dap.listeners.before.event_terminated.mason = function()
	ended = true
end
dap.listeners.on_session.mason = function(old, new)
	if old and not new then
		ended = true
	end
end
dap.listeners.before.event_output.mason = function(_, ev)
	if ev.category == "stderr" or ev.category == "stdout" then
		output = (output .. ev.output):sub(-4096)
	end
end

local function launch(c)
	local config = {
		type = c.adapter,
		name = "Mason",
		request = "launch",
		program = c.file,
		cwd = vim.fn.getcwd(),
		args = c.args,
	}
	local adapter = { type = "executable", options = { detached = false } }
	if c.adapter == "python" then
		adapter.command = bin .. "debugpy-adapter"
		config.console, config.subProcess, config.redirectOutput = "internalConsole", false, true
		config.python = vim.fn.executable(".venv/bin/python") == 1 and config.cwd .. "/.venv/bin/python"
			or vim.fn.exepath("python3")
	elseif c.adapter == "go" then
		adapter = {
			type = "server",
			host = "127.0.0.1",
			port = "${port}",
			executable = { command = bin .. "dlv", args = { "dap", "-l", "127.0.0.1:${port}" }, detached = false },
		}
		config.mode = c.file:match("_test%.go$") and "test" or "debug"
		if vim.fs.root(c.file, "go.mod") then
			config.program = vim.fs.dirname(c.file)
		end
		config.output = vim.fn.tempname()
	elseif c.adapter == "bash" then
		adapter.command = bin .. "bash-debug-adapter"
		config.pathBashdbLib = mason .. "/packages/bash-debug-adapter/extension/bashdb_dir"
		config.pathBashdb = config.pathBashdbLib .. "/bashdb"
		config.pathBash = vim.fn.exepath("bash")
		config.pathCat, config.pathMkfifo, config.pathPkill = "/bin/cat", "/usr/bin/mkfifo", "/usr/bin/pkill"
		config.env, config.argsString, config.terminalKind = vim.empty_dict(), "", "debugConsole"
	end
	local exe = adapter.command or adapter.executable.command
	assert(vim.fn.executable(exe) == 1, "Missing Mason adapter: " .. exe)
	dap.adapters[c.adapter] = adapter
	local buf = vim.fn.bufadd(c.file)
	vim.fn.bufload(buf)
	for _, line in ipairs(c.breakpoints) do
		assert(line <= vim.api.nvim_buf_line_count(buf), "Breakpoint outside file")
		require("dap.breakpoints").set({}, buf, line)
	end
	dap.run(config)
end

local function shutdown()
	if dap.session() and not ended then
		dap.disconnect({ terminateDebuggee = true }, function()
			ended = true
		end)
		vim.wait(3200, function()
			return ended
		end, 20)
	end
	ended = true
end

local function stopped()
	local s = dap.session()
	return s and s.stopped_thread_id and s.current_frame
end

local function frame(f)
	return { file = f.source and f.source.path, line = f.line, name = f.name }
end

local function variables(f, names)
	-- bash-debug-adapter only enumerates PWD and the last exit status.
	if dap.session().config.type == "bash" and names and #names > 0 then
		local results = {}
		for _, name in ipairs(names) do
			assert(name:match("^[%a_][%w_]*$"), "Expected a Bash variable name")
			local done = false
			dap.session()
				:request(
					"evaluate",
					{ frameId = f.id, context = "hover", expression = "$" .. name },
					function(err, body)
						table.insert(results, { name = name, value = body and body.result or tostring(err) })
						done = true
					end
				)
			assert(
				vim.wait(1500, function()
					return done
				end, 20),
				"Variable request timed out"
			)
		end
		return results
	end
	vim.wait(3000, function()
		if not f.scopes then
			return false
		end
		for _, scope in ipairs(f.scopes) do
			if not scope.expensive and not scope.variables then
				return false
			end
		end
		return true
	end, 20)
	local result = {}
	for _, scope in ipairs(f.scopes or {}) do
		for _, v in ipairs(scope.variables or {}) do
			if #result < 64 and (not names or vim.tbl_contains(names, v.name)) then
				table.insert(result, { scope = scope.name, name = v.name, value = v.value:sub(1, 300), type = v.type })
			end
		end
	end
	return result
end

local resume = { next = dap.step_over, stepIn = dap.step_into, stepOut = dap.step_out, continue = dap.continue }
local function run(c)
	local before = stops
	if c.action == "stop" then
		shutdown()
	elseif c.action == "launch" then
		launch(c)
	elseif resume[c.action] then
		if not stopped() then
			return { state = ended and "ended" or "running" }
		end
		dap.session().current_frame = nil
		resume[c.action]()
	end
	if c.action == "launch" or resume[c.action] then
		vim.wait(20000, function()
			return failure or ended or (stops > before and stopped() and dap.session().initialized)
		end, 20)
		-- BashDB initially reports the first executable line even with later breakpoints.
		if
			c.adapter == "bash"
			and stopped()
			and #c.breakpoints > 0
			and not vim.tbl_contains(c.breakpoints, stopped().line)
		then
			return run({ action = "continue" })
		end
	end
	if failure then
		error(failure)
	end
	local f, s = stopped(), dap.session()
	local result = { state = ended and "ended" or f and "stopped" or "running", exitCode = exitCode }
	if f and not ended then
		result.reason, result.frame = reason, frame(f)
		if c.action == "stack" then
			local frames = s.threads[s.stopped_thread_id].frames
			result.stack = vim.tbl_map(frame, vim.list_slice(frames, 1, 32))
		elseif c.action == "variables" then
			result.variables = variables(f, c.names)
		end
	end
	if output ~= "" then
		result.output, output = output, ""
	end
	return result
end

local partial = ""
vim.fn.stdioopen({
	on_stdin = function(id, lines)
		if #lines == 1 and lines[1] == "" then
			vim.schedule(function()
				pcall(shutdown)
				vim.cmd("qa!")
			end)
			return
		end
		partial = partial .. table.concat(lines, "\n")
		if partial:sub(-1) ~= "\n" then
			return
		end
		local payload = partial
		partial = ""
		vim.schedule(function()
			local ok, result = pcall(function()
				return run(vim.json.decode(payload))
			end)
			vim.fn.chansend(id, vim.json.encode(ok and result or { error = tostring(result) }) .. "\n")
		end)
	end,
})
