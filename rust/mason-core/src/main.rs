#![forbid(unsafe_code)]

use mason_core::{
    DebugAction, DebugAdapter, LspOperation, lsp_position, project_file_allowed, validate_launch,
};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const PROTOCOL: &str = "v1";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_LSP_OUTPUT_BYTES: usize = 128 * 1024;
const LSP_TIMEOUT: Duration = Duration::from_secs(15);
const DAP_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

type Result<T> = std::result::Result<T, String>;

struct Service {
    request_lua: Option<PathBuf>,
    debug_lua: Option<PathBuf>,
    hosts: HashMap<String, DebugHost>,
}

impl Service {
    fn new() -> Self {
        Self {
            request_lua: None,
            debug_lua: None,
            hosts: HashMap::new(),
        }
    }

    fn handle(&mut self, line: &str) -> (String, bool) {
        let parts: Vec<&str> = line.trim_end_matches('\r').split('\t').collect();
        let command = parts.get(1).copied().unwrap_or("");
        let stop = command == "shutdown";
        let response = match self.dispatch(&parts) {
            Ok(response) => response,
            Err(error) => response_error(&error),
        };
        (response, stop)
    }

    fn dispatch(&mut self, parts: &[&str]) -> Result<String> {
        if parts.first().copied() != Some(PROTOCOL) {
            return Err("Unsupported Mason sidecar protocol".to_string());
        }
        let command = parts
            .get(1)
            .copied()
            .ok_or_else(|| "Missing Mason sidecar command".to_string())?;
        match command {
            "init" => self.init(parts),
            "ping" => {
                expect_len(parts, 2)?;
                Ok(response_ok(command, &[]))
            }
            "lsp" => self.lsp(parts),
            "prepare_launch" => self.prepare_launch(parts),
            "dap_launch" => self.dap_launch(parts),
            "dap_action" => self.dap_action(parts),
            "dap_close" => self.dap_close(parts),
            "shutdown" => {
                expect_len(parts, 2)?;
                self.close_all();
                Ok(response_ok(command, &[]))
            }
            _ => Err(format!("Unknown Mason sidecar command: {command}")),
        }
    }

    fn init(&mut self, parts: &[&str]) -> Result<String> {
        expect_len(parts, 4)?;
        let request_lua = decode_path(parts[2], "request.lua")?;
        let debug_lua = decode_path(parts[3], "debug.lua")?;
        ensure_regular_file(&request_lua, "request.lua")?;
        ensure_regular_file(&debug_lua, "debug.lua")?;
        self.request_lua = Some(request_lua);
        self.debug_lua = Some(debug_lua);
        Ok(response_ok("init", &[]))
    }

    fn lsp(&self, parts: &[&str]) -> Result<String> {
        expect_len(parts, 7)?;
        let root = decode_path(parts[2], "session directory")?;
        let file = decode_path(parts[3], "project file")?;
        let operation =
            LspOperation::from_name(parts[4]).ok_or_else(|| "Unknown LSP operation".to_string())?;
        let line = parse_optional_usize(parts[5], "line")?;
        let column = parse_optional_usize(parts[6], "column")?;
        let project = canonical_project_file(&root, &file)?;
        if operation.requires_position() {
            let line_number = line.ok_or_else(|| {
                "Specify a valid one-based line and character column.".to_string()
            })?;
            let source_line = read_source_line(&project.file, line_number)?;
            if lsp_position(line, column, Some(&source_line)).is_none() {
                return Err("Specify a valid one-based line and character column.".to_string());
            }
        }
        let request_lua = self
            .request_lua
            .as_deref()
            .ok_or_else(|| "Mason sidecar is not initialized".to_string())?;
        let output = run_lsp(
            request_lua,
            &project.root,
            &project.file,
            parts[4],
            line,
            column,
        )?;
        Ok(response_ok("lsp", &[output]))
    }

    fn prepare_launch(&mut self, parts: &[&str]) -> Result<String> {
        expect_min_len(parts, 6)?;
        let session_id = decode_text(parts[2], "session id")?;
        let launch = parse_launch(parts, 3)?;
        self.expire_idle(&session_id);
        if let Some(host) = self.hosts.get(&session_id)
            && host.root == launch.root
        {
            return Err("Stop the current debugger first".to_string());
        }
        if let Some(mut host) = self.hosts.remove(&session_id) {
            host.close();
        }
        let descriptor = launch_descriptor(&launch);
        Ok(response_ok(
            "prepare_launch",
            &[
                launch.adapter.name().to_string(),
                launch.relative,
                descriptor,
            ],
        ))
    }

    fn dap_launch(&mut self, parts: &[&str]) -> Result<String> {
        expect_min_len(parts, 6)?;
        let session_id = decode_text(parts[2], "session id")?;
        self.expire_idle(&session_id);
        if self.hosts.contains_key(&session_id) {
            return Err("Stop the current debugger first".to_string());
        }
        let launch = parse_launch(parts, 3)?;
        let command = dap_launch_command(&launch);
        let debug_lua = self
            .debug_lua
            .as_deref()
            .ok_or_else(|| "Mason sidecar is not initialized".to_string())?;
        let mut host = DebugHost::spawn(&launch.root, debug_lua)?;
        let response = host.request(&command)?;
        if response_is_error(&response) || response_is_ended(&response) {
            host.close();
        } else {
            self.hosts.insert(session_id, host);
        }
        Ok(response_ok("dap_launch", &[response]))
    }

    fn dap_action(&mut self, parts: &[&str]) -> Result<String> {
        expect_min_len(parts, 6)?;
        let session_id = decode_text(parts[2], "session id")?;
        let root = decode_path(parts[3], "session directory")?;
        let action =
            DebugAction::from_name(parts[4]).ok_or_else(|| "Unknown DAP action".to_string())?;
        let names = parse_names(parts, 5)?;
        self.expire_idle(&session_id);
        let Some(mut host) = self.hosts.remove(&session_id) else {
            return Ok(response_ok("dap_action", &[idle_result()]));
        };
        let canonical_root = fs::canonicalize(&root)
            .map_err(|error| format!("Cannot resolve session directory: {error}"))?;
        if canonical_root != host.root {
            host.close();
            return Ok(response_ok("dap_action", &[idle_result()]));
        }
        let command = dap_action_command(action, &names);
        let response = host.request(&command)?;
        if response_is_error(&response) || response_is_ended(&response) {
            host.close();
        } else {
            self.hosts.insert(session_id, host);
        }
        Ok(response_ok("dap_action", &[response]))
    }

    fn dap_close(&mut self, parts: &[&str]) -> Result<String> {
        expect_len(parts, 3)?;
        let session_id = decode_text(parts[2], "session id")?;
        if let Some(mut host) = self.hosts.remove(&session_id) {
            host.close();
        }
        Ok(response_ok("dap_close", &[]))
    }

    fn expire_idle(&mut self, session_id: &str) {
        let expired = self
            .hosts
            .get(session_id)
            .is_some_and(|host| host.last_activity.elapsed() >= DAP_IDLE_TIMEOUT);
        if expired && let Some(mut host) = self.hosts.remove(session_id) {
            host.close();
        }
    }

    fn close_all(&mut self) {
        for (_, mut host) in self.hosts.drain() {
            host.close();
        }
    }
}

struct ProjectFile {
    root: PathBuf,
    file: PathBuf,
    relative: String,
}

struct LaunchInput {
    root: PathBuf,
    file: PathBuf,
    relative: String,
    adapter: DebugAdapter,
    args: Vec<String>,
    breakpoints: Vec<usize>,
}

struct DebugHost {
    root: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<std::process::ChildStdout>,
    last_activity: Instant,
}

impl DebugHost {
    fn spawn(root: &Path, debug_lua: &Path) -> Result<Self> {
        let mut command = Command::new("nvim");
        command
            .args([
                "--headless",
                "-u",
                "NONE",
                "-i",
                "NONE",
                "-n",
                "-c",
                "lua local ok, err = pcall(dofile, vim.env.MASON_DAP_BRIDGE); if not ok then io.stderr:write(tostring(err) .. '\\n'); os.exit(1) end",
            ])
            .current_dir(root)
            .env("HOME", home_directory())
            .env("XDG_DATA_HOME", data_directory())
            .env("TMPDIR", env::var("TMPDIR").unwrap_or_default())
            .env("LANG", "en_US.UTF-8")
            .env("MASON_DAP_BRIDGE", debug_lua)
            .env("PATH", mason_path())
            .env("GOPROXY", "off")
            .env("GOTOOLCHAIN", "local")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command
            .spawn()
            .map_err(|error| format!("Cannot start Neovim for DAP: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Neovim DAP stdin is unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Neovim DAP stdout is unavailable".to_string())?;
        Ok(Self {
            root: root.to_path_buf(),
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            last_activity: Instant::now(),
        })
    }

    fn request(&mut self, command: &str) -> Result<String> {
        if self
            .child
            .try_wait()
            .map_err(|error| format!("Cannot inspect DAP host: {error}"))?
            .is_some()
        {
            return Err("Debug host exited".to_string());
        }
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "Debug host is closed".to_string())?;
        stdin
            .write_all(command.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|error| format!("Cannot send DAP request: {error}"))?;
        let mut line = String::new();
        loop {
            line.clear();
            let count = self
                .stdout
                .read_line(&mut line)
                .map_err(|error| format!("Cannot read DAP response: {error}"))?;
            if count == 0 {
                return Err("Debug host exited without a response".to_string());
            }
            if line.len() > MAX_RESPONSE_BYTES {
                return Err("DAP response is too large".to_string());
            }
            if !line.trim().is_empty() {
                self.last_activity = Instant::now();
                return Ok(line.trim_end_matches(['\r', '\n']).to_string());
            }
        }
    }

    fn close(&mut self) {
        self.stdin.take();
        match self.child.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) => {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            Err(_) => {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

impl Drop for DebugHost {
    fn drop(&mut self) {
        self.close();
    }
}

fn parse_launch(parts: &[&str], offset: usize) -> Result<LaunchInput> {
    let root = decode_path(
        parts
            .get(offset)
            .ok_or_else(|| "Missing session directory".to_string())?,
        "session directory",
    )?;
    let file = decode_path(
        parts
            .get(offset + 1)
            .ok_or_else(|| "Missing project file".to_string())?,
        "project file",
    )?;
    let project = canonical_project_file(&root, &file)?;
    let mut cursor = offset + 2;
    let args = parse_text_list(parts, &mut cursor, "arguments")?;
    let breakpoints = parse_number_list(parts, &mut cursor, "breakpoints")?;
    if cursor != parts.len() {
        return Err("Unexpected fields in DAP launch request".to_string());
    }
    let adapter = DebugAdapter::from_path(&project.file.to_string_lossy())
        .ok_or_else(|| "Expected .py, .go, .sh or .bash".to_string())?;
    let argument_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    validate_launch(
        &project.file.to_string_lossy(),
        adapter,
        &argument_refs,
        &breakpoints,
    )
    .map_err(format_launch_error)?;
    Ok(LaunchInput {
        root: project.root,
        file: project.file,
        relative: project.relative,
        adapter,
        args,
        breakpoints,
    })
}

fn parse_names(parts: &[&str], offset: usize) -> Result<Vec<String>> {
    let mut cursor = offset;
    let names = parse_text_list(parts, &mut cursor, "variable names")?;
    if cursor != parts.len() {
        return Err("Unexpected fields in DAP action request".to_string());
    }
    Ok(names)
}

fn parse_text_list(parts: &[&str], cursor: &mut usize, label: &str) -> Result<Vec<String>> {
    let count = parse_count(parts.get(*cursor).copied(), label)?;
    *cursor += 1;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        let field = parts
            .get(*cursor)
            .ok_or_else(|| format!("Missing {label}"))?;
        values.push(decode_text(field, label)?);
        *cursor += 1;
    }
    Ok(values)
}

fn parse_number_list(parts: &[&str], cursor: &mut usize, label: &str) -> Result<Vec<usize>> {
    let count = parse_count(parts.get(*cursor).copied(), label)?;
    *cursor += 1;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        let field = parts
            .get(*cursor)
            .ok_or_else(|| format!("Missing {label}"))?;
        let value = field
            .parse::<usize>()
            .map_err(|_| format!("Invalid {label} value"))?;
        values.push(value);
        *cursor += 1;
    }
    Ok(values)
}

fn parse_count(field: Option<&str>, label: &str) -> Result<usize> {
    let count = field
        .ok_or_else(|| format!("Missing {label} count"))?
        .parse::<usize>()
        .map_err(|_| format!("Invalid {label} count"))?;
    if count > 64 {
        return Err(format!("Too many {label}"));
    }
    Ok(count)
}

fn canonical_project_file(root: &Path, file: &Path) -> Result<ProjectFile> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("Cannot resolve session directory: {error}"))?;
    let file =
        fs::canonicalize(file).map_err(|error| format!("Cannot resolve project file: {error}"))?;
    let metadata =
        fs::metadata(&file).map_err(|error| format!("Cannot inspect project file: {error}"))?;
    let relative_path = file
        .strip_prefix(&root)
        .map_err(|_| "Expected a regular file inside the session directory".to_string())?;
    let relative = relative_path.to_string_lossy().replace('\\', "/");
    if !project_file_allowed(&relative, metadata.is_file()) {
        return Err("Expected a regular file inside the session directory".to_string());
    }
    Ok(ProjectFile {
        root,
        file,
        relative,
    })
}

fn read_source_line(file: &Path, line: usize) -> Result<String> {
    if line == 0 {
        return Err("Specify a valid one-based line and character column.".to_string());
    }
    let content =
        fs::read_to_string(file).map_err(|error| format!("Cannot read project file: {error}"))?;
    content
        .split('\n')
        .nth(line - 1)
        .map(|value| value.trim_end_matches('\r').to_string())
        .ok_or_else(|| "Specify a valid one-based line and character column.".to_string())
}

fn run_lsp(
    request_lua: &Path,
    root: &Path,
    file: &Path,
    operation: &str,
    line: Option<usize>,
    column: Option<usize>,
) -> Result<String> {
    let mut command = Command::new("nvim");
    command
        .args(["--headless", "-u", "NONE", "-i", "NONE", "-n", "-l"])
        .arg(request_lua)
        .arg(file)
        .arg(root)
        .arg(operation)
        .arg(line.map_or_else(String::new, |value| value.to_string()))
        .arg(column.map_or_else(String::new, |value| value.to_string()))
        .current_dir(root)
        .env("PATH", mason_path());
    let output = run_capture(command, LSP_TIMEOUT, MAX_LSP_OUTPUT_BYTES)?;
    let result = output.trim();
    if result.is_empty() {
        return Err("Neovim LSP client returned an empty response".to_string());
    }
    Ok(result.to_string())
}

fn run_capture(mut command: Command, timeout: Duration, max_output: usize) -> Result<String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("Cannot start Neovim LSP client: {error}"))?;
    // Read while the client runs: a long answer fills the pipe and would stop it from exiting.
    let stdout = read_in_background(child.stdout.take());
    let stderr = read_in_background(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("Cannot inspect Neovim LSP client: {error}"))?
        {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Neovim LSP client timed out".to_string());
        }
        thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout.join().unwrap_or_default();
    if stdout.len() > max_output {
        return Err("Neovim LSP response is too large".to_string());
    }
    if !status.success() {
        let stderr = stderr.join().unwrap_or_default();
        let error = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(if error.is_empty() {
            "Neovim LSP client exited with an error".to_string()
        } else {
            error
        });
    }
    String::from_utf8(stdout).map_err(|_| "Neovim LSP client returned non-UTF-8 output".to_string())
}

fn read_in_background(source: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut source) = source {
            let _ = source.read_to_end(&mut bytes);
        }
        bytes
    })
}

fn launch_descriptor(launch: &LaunchInput) -> String {
    let mut values = Vec::with_capacity(2 + launch.args.len());
    values.push(launch.adapter.name().to_string());
    values.push(launch.relative.clone());
    values.extend(launch.args.iter().cloned());
    json_array_strings(&values)
}

fn dap_launch_command(launch: &LaunchInput) -> String {
    format!(
        "{{\"action\":\"launch\",\"adapter\":{},\"file\":{},\"args\":{},\"breakpoints\":{}}}",
        json_string(launch.adapter.name()),
        json_string(&launch.file.to_string_lossy()),
        json_array_strings(&launch.args),
        json_array_numbers(&launch.breakpoints),
    )
}

fn dap_action_command(action: DebugAction, names: &[String]) -> String {
    let mut command = format!("{{\"action\":{}", json_string(action.name()));
    if action == DebugAction::Variables {
        command.push_str(",\"names\":");
        command.push_str(&json_array_strings(names));
    }
    command.push('}');
    command
}

fn idle_result() -> String {
    "{\"state\":\"idle\"}".to_string()
}

fn response_is_error(response: &str) -> bool {
    response.trim_start().starts_with("{\"error\"")
}

fn response_is_ended(response: &str) -> bool {
    response.contains("\"state\":\"ended\"")
}

fn format_launch_error(error: mason_core::LaunchError) -> String {
    match error {
        mason_core::LaunchError::UnsupportedFile => "Expected .py, .go, .sh or .bash".to_string(),
        mason_core::LaunchError::BashPath => {
            "bash-debug-adapter requires a simple path without shell metacharacters".to_string()
        }
        mason_core::LaunchError::ArgumentControlCharacter => {
            "Expected single-line arguments".to_string()
        }
        mason_core::LaunchError::BashArgument => {
            "Unsupported metacharacter in Bash arguments".to_string()
        }
        mason_core::LaunchError::TooManyArguments => "Too many arguments".to_string(),
        mason_core::LaunchError::TooManyBreakpoints => "Too many breakpoints".to_string(),
        mason_core::LaunchError::InvalidBreakpoint => "Breakpoints must start at one".to_string(),
    }
}

fn ensure_regular_file(path: &Path, label: &str) -> Result<()> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("Cannot inspect {label}: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("{label} must be a regular file"));
    }
    Ok(())
}

fn decode_path(field: &str, label: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(decode_text(field, label)?))
}

fn decode_text(field: &str, label: &str) -> Result<String> {
    let bytes = base64_decode(field).map_err(|error| format!("Invalid {label}: {error}"))?;
    String::from_utf8(bytes).map_err(|_| format!("{label} must be UTF-8"))
}

fn parse_optional_usize(field: &str, label: &str) -> Result<Option<usize>> {
    if field.is_empty() {
        return Ok(None);
    }
    field
        .parse::<usize>()
        .map(Some)
        .map_err(|_| format!("Invalid {label}"))
}

fn expect_len(parts: &[&str], expected: usize) -> Result<()> {
    if parts.len() == expected {
        Ok(())
    } else {
        Err("Invalid Mason sidecar request fields".to_string())
    }
}

fn expect_min_len(parts: &[&str], minimum: usize) -> Result<()> {
    if parts.len() >= minimum {
        Ok(())
    } else {
        Err("Invalid Mason sidecar request fields".to_string())
    }
}

fn response_ok(command: &str, fields: &[String]) -> String {
    let mut response = format!("{PROTOCOL}\tok\t{command}");
    for field in fields {
        response.push('\t');
        response.push_str(&base64_encode(field.as_bytes()));
    }
    response
}

fn response_error(error: &str) -> String {
    format!("{PROTOCOL}\terror\t{}", base64_encode(error.as_bytes()))
}

fn home_directory() -> String {
    env::var("HOME").unwrap_or_else(|_| "/".to_string())
}

fn data_directory() -> String {
    env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{}/.local/share", home_directory()))
}

fn mason_path() -> String {
    [
        format!("{}/nvim/mason/bin", data_directory()),
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
        env::var("PATH").unwrap_or_default(),
    ]
    .into_iter()
    .filter(|value| !value.is_empty())
    .collect::<Vec<_>>()
    .join(":")
}

fn json_string(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn json_array_strings(values: &[String]) -> String {
    let values = values
        .iter()
        .map(|value| json_string(value))
        .collect::<Vec<_>>()
        .join(",");
    format!("[{values}]")
}

fn json_array_numbers(values: &[usize]) -> String {
    let values = values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!("[{values}]")
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied();
        let third = chunk.get(2).copied();
        output.push(ALPHABET[(first >> 2) as usize] as char);
        output.push(ALPHABET[((first & 0x03) << 4 | second.unwrap_or(0) >> 4) as usize] as char);
        output.push(second.map_or('=', |value| {
            ALPHABET[((value & 0x0f) << 2 | third.unwrap_or(0) >> 6) as usize] as char
        }));
        output.push(third.map_or('=', |value| ALPHABET[(value & 0x3f) as usize] as char));
    }
    output
}

fn base64_decode(value: &str) -> Result<Vec<u8>> {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err("base64 length is not a multiple of four".to_string());
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let last = index + 1 == bytes.len().div_ceil(4);
        let first = base64_value(chunk[0]).ok_or_else(|| "invalid base64 character".to_string())?;
        let second =
            base64_value(chunk[1]).ok_or_else(|| "invalid base64 character".to_string())?;
        let third = if chunk[2] == b'=' {
            None
        } else {
            Some(base64_value(chunk[2]).ok_or_else(|| "invalid base64 character".to_string())?)
        };
        let fourth = if chunk[3] == b'=' {
            None
        } else {
            Some(base64_value(chunk[3]).ok_or_else(|| "invalid base64 character".to_string())?)
        };
        if (!last && (third.is_none() || fourth.is_none())) || (third.is_none() && fourth.is_some())
        {
            return Err("invalid base64 padding".to_string());
        }
        output.push((first << 2) | (second >> 4));
        if let Some(third) = third {
            output.push((second << 4) | (third >> 2));
            if let Some(fourth) = fourth {
                output.push((third << 6) | fourth);
            }
        }
    }
    Ok(output)
}

fn base64_value(value: u8) -> Option<u8> {
    match value {
        b'A'..=b'Z' => Some(value - b'A'),
        b'a'..=b'z' => Some(value - b'a' + 26),
        b'0'..=b'9' => Some(value - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

trait DebugActionName {
    fn name(self) -> &'static str;
}

impl DebugActionName for DebugAction {
    fn name(self) -> &'static str {
        match self {
            DebugAction::Launch => "launch",
            DebugAction::Status => "status",
            DebugAction::Stack => "stack",
            DebugAction::Variables => "variables",
            DebugAction::Next => "next",
            DebugAction::StepIn => "stepIn",
            DebugAction::StepOut => "stepOut",
            DebugAction::Continue => "continue",
            DebugAction::Stop => "stop",
        }
    }
}

trait DebugAdapterName {
    fn name(self) -> &'static str;
}

impl DebugAdapterName for DebugAdapter {
    fn name(self) -> &'static str {
        match self {
            DebugAdapter::Python => "python",
            DebugAdapter::Go => "go",
            DebugAdapter::Bash => "bash",
        }
    }
}

fn main() {
    let stdin = io::stdin();
    let mut service = Service::new();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("Mason sidecar stdin error: {error}");
                break;
            }
        };
        let (response, stop) = service.handle(&line);
        println!("{response}");
        if let Err(error) = io::stdout().flush() {
            eprintln!("Mason sidecar stdout error: {error}");
            break;
        }
        if stop {
            break;
        }
    }
    service.close_all();
}
