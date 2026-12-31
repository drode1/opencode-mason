#![forbid(unsafe_code)]

//! Runs headless Neovim for the plugin: one LSP request, or the debugger of one chat.
//!
//! The plugin starts one process for each of them, so a slow or stuck one holds up no other.
//! Requests and answers are lines of tab-separated fields; text fields are base64.

use mason_core::{DebugAdapter, validate_launch};
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const PROTOCOL: &str = "v2";
const MAX_LSP_OUTPUT_BYTES: usize = 128 * 1024;
const LSP_TIMEOUT: Duration = Duration::from_secs(15);
/// The bridge ends the debugged program in at most 3.2 seconds.
const DAP_CLOSE_TIMEOUT: Duration = Duration::from_millis(4_500);

type Result<T> = std::result::Result<T, String>;
/// Shared with the thread that reads requests: closing it asks Neovim to end the program.
type HostInput = Arc<Mutex<Option<ChildStdin>>>;

#[derive(Default)]
struct Service {
    launch: Option<LaunchInput>,
    host: Option<DebugHost>,
    input: HostInput,
}

impl Service {
    fn handle(&mut self, line: &str) -> String {
        self.dispatch(line).map_or_else(
            |error| response("error", &[error]),
            |fields| response("ok", &fields),
        )
    }

    fn dispatch(&mut self, line: &str) -> Result<Vec<String>> {
        let mut fields = Fields::new(line)?;
        match fields.raw()? {
            "lsp" => {
                let script = fields.path()?;
                let project = ProjectFile::resolve(&fields.path()?, &fields.path()?)?;
                let position = [fields.raw()?, fields.raw()?, fields.raw()?];
                fields.end()?;
                Ok(vec![run_lsp(&script, &project, position)?])
            }
            "prepare_launch" => {
                let project = ProjectFile::resolve(&fields.path()?, &fields.path()?)?;
                let breakpoints = fields.raw()?.to_string();
                let args = fields.texts()?;
                let adapter = validate_launch(&project.file, &args)?;
                let launch = LaunchInput {
                    project,
                    adapter,
                    args,
                    breakpoints,
                };
                let answer = vec![launch.project.relative.clone(), launch.descriptor()];
                self.launch = Some(launch);
                Ok(answer)
            }
            // Starts what `prepare_launch` checked and the user approved.
            "launch" => {
                let script = fields.path()?;
                fields.end()?;
                let launch = self.launch.take().ok_or("No launch is prepared")?;
                let host = DebugHost::spawn(&launch.project.root, &script, &self.input)?;
                self.host
                    .insert(host)
                    .request(&launch.command())
                    .map(|answer| vec![answer])
            }
            "action" => {
                let action = fields.raw()?;
                let names = fields.texts()?;
                let host = self.host.as_mut().ok_or("No debugger is running")?;
                host.request(&action_command(action, &names))
                    .map(|answer| vec![answer])
            }
            command => Err(format!("Unknown Mason sidecar command: {command}")),
        }
    }
}

/// The fields of one request, taken in their order.
struct Fields<'a>(std::str::Split<'a, char>);

impl<'a> Fields<'a> {
    fn new(line: &'a str) -> Result<Self> {
        let mut fields = Self(line.split('\t'));
        match fields.raw()? {
            PROTOCOL => Ok(fields),
            _ => Err("Unsupported Mason sidecar protocol".to_string()),
        }
    }

    fn raw(&mut self) -> Result<&'a str> {
        self.0
            .next()
            .ok_or_else(|| "Missing Mason sidecar field".to_string())
    }

    fn text(&mut self) -> Result<String> {
        decode_text(self.raw()?)
    }

    fn path(&mut self) -> Result<PathBuf> {
        self.text().map(PathBuf::from)
    }

    /// All remaining fields.
    fn texts(self) -> Result<Vec<String>> {
        self.0.map(decode_text).collect()
    }

    fn end(mut self) -> Result<()> {
        match self.0.next() {
            None => Ok(()),
            Some(_) => Err("Unexpected Mason sidecar field".to_string()),
        }
    }
}

struct ProjectFile {
    root: PathBuf,
    file: PathBuf,
    relative: String,
}

impl ProjectFile {
    fn resolve(root: &Path, file: &Path) -> Result<Self> {
        let root = fs::canonicalize(root)
            .map_err(|error| format!("Cannot resolve session directory: {error}"))?;
        let file = fs::canonicalize(file)
            .map_err(|error| format!("Cannot resolve project file: {error}"))?;
        let relative = file.strip_prefix(&root).ok().filter(|_| file.is_file());
        let relative = relative
            .ok_or("Expected a regular file inside the session directory")?
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            root,
            file,
            relative,
        })
    }
}

struct LaunchInput {
    project: ProjectFile,
    adapter: DebugAdapter,
    args: Vec<String>,
    /// Line numbers, already checked by the tool's schema, separated by commas.
    breakpoints: String,
}

impl LaunchInput {
    /// What the user is asked to allow.
    fn descriptor(&self) -> String {
        let mut values = vec![
            self.adapter.name().to_string(),
            self.project.relative.clone(),
        ];
        values.extend(self.args.iter().cloned());
        json_array_strings(&values)
    }

    fn command(&self) -> String {
        format!(
            "{{\"action\":\"launch\",\"adapter\":{},\"file\":{},\"args\":{},\"breakpoints\":[{}]}}",
            json_string(self.adapter.name()),
            json_string(&self.project.file.to_string_lossy()),
            json_array_strings(&self.args),
            self.breakpoints,
        )
    }
}

/// Without names the bridge returns every variable; an empty list would select none.
fn action_command(action: &str, names: &[String]) -> String {
    let names = if names.is_empty() {
        String::new()
    } else {
        format!(",\"names\":{}", json_array_strings(names))
    };
    format!("{{\"action\":{}{names}}}", json_string(action))
}

/// One headless Neovim with nvim-dap.
struct DebugHost {
    child: Child,
    input: HostInput,
    output: BufReader<ChildStdout>,
    errors: thread::JoinHandle<Vec<u8>>,
}

impl DebugHost {
    fn spawn(root: &Path, debug_lua: &Path, input: &HostInput) -> Result<Self> {
        let mut command = Command::new("nvim");
        command
            .args(["--headless", "-u", "NONE", "-i", "NONE", "-n", "-c"])
            .arg("lua local ok, err = pcall(dofile, vim.env.MASON_DAP_BRIDGE); if not ok then io.stderr:write(tostring(err) .. '\\n'); os.exit(1) end")
            .current_dir(root)
            // The debugged program must not see the tokens in OpenCode's environment.
            .env_clear()
            .env("HOME", home_directory())
            .env("XDG_DATA_HOME", data_directory())
            .env("LANG", "en_US.UTF-8")
            .env("MASON_DAP_BRIDGE", debug_lua)
            .env("PATH", mason_path())
            .env("GOPROXY", "off")
            .env("GOTOOLCHAIN", "local")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(directory) = env::var_os("TMPDIR") {
            command.env("TMPDIR", directory);
        }
        let mut child = command.spawn().map_err(|error| start_error(&error))?;
        *input.lock().unwrap() = child.stdin.take();
        Ok(Self {
            input: Arc::clone(input),
            output: BufReader::new(child.stdout.take().ok_or("Neovim has no output")?),
            errors: read_in_background(child.stderr.take()),
            child,
        })
    }

    fn request(&mut self, command: &str) -> Result<String> {
        if let Some(input) = self.input.lock().unwrap().as_mut() {
            // A failed write means that Neovim has exited, which the read below reports.
            let _ = input.write_all(format!("{command}\n").as_bytes());
        }
        let mut line = Vec::new();
        while line.trim_ascii().is_empty() {
            line.clear();
            let count = self.output.read_until(b'\n', &mut line);
            if count.map_err(|error| format!("Cannot read DAP response: {error}"))? == 0 {
                return Err(self.exit_reason());
            }
        }
        Ok(text(&line))
    }

    fn exit_reason(&mut self) -> String {
        self.close();
        let errors = std::mem::replace(&mut self.errors, thread::spawn(Vec::new));
        let errors = errors.join().unwrap_or_default();
        match text(&errors[errors.len().saturating_sub(1024)..]) {
            reason if reason.is_empty() => "Debug host exited".to_string(),
            reason => reason,
        }
    }

    /// Lets Neovim end the debugged program, and stops it only when it does not.
    fn close(&mut self) {
        self.input.lock().unwrap().take();
        let started = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) {
            if started.elapsed() >= DAP_CLOSE_TIMEOUT {
                // The plugin starts this process as the leader of a group that holds the program too.
                let group = std::process::id().to_string();
                let _ = Command::new("/bin/sh")
                    .args(["-c", "kill -KILL -\"$0\"", &group])
                    .status();
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The bridge cuts long values by bytes, which can split a character.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.trim_ascii()).into_owned()
}

fn run_lsp(script: &Path, project: &ProjectFile, position: [&str; 3]) -> Result<String> {
    let mut command = Command::new("nvim");
    command
        .args(["--headless", "-u", "NONE", "-i", "NONE", "-n", "-l"])
        .args([script, &project.file, &project.root])
        .args(position)
        .current_dir(&project.root)
        .env("PATH", mason_path());
    let output = run_capture(command, LSP_TIMEOUT, MAX_LSP_OUTPUT_BYTES)?;
    if output.is_empty() {
        return Err("Neovim LSP client returned an empty response".to_string());
    }
    Ok(output)
}

fn start_error(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "Neovim (nvim) is required and was not found.".to_string(),
        _ => format!("Cannot start Neovim: {error}"),
    }
}

fn run_capture(mut command: Command, timeout: Duration, max_output: usize) -> Result<String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| start_error(&error))?;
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
    Ok(text(&stdout))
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

fn decode_text(field: &str) -> Result<String> {
    let bytes = base64_decode(field).map_err(|error| format!("Invalid field: {error}"))?;
    String::from_utf8(bytes).map_err(|_| "A field must be UTF-8".to_string())
}

fn response(status: &str, fields: &[String]) -> String {
    let mut response = format!("{PROTOCOL}\t{status}");
    for field in fields {
        response.push('\t');
        response.push_str(&base64_encode(field.as_bytes()));
    }
    response
}

fn home_directory() -> String {
    env::var("HOME").unwrap_or_else(|_| "/".to_string())
}

fn data_directory() -> String {
    env::var("XDG_DATA_HOME")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("{}/.local/share", home_directory()))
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

fn main() {
    let (sender, requests) = mpsc::channel();
    let mut service = Service::default();
    let input = Arc::clone(&service.input);
    // Reads apart from the work, so that the plugin can end a step that is still running.
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(io::Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
        input.lock().unwrap().take();
    });
    for line in requests {
        let mut stdout = io::stdout().lock();
        if writeln!(stdout, "{}", service.handle(&line)).is_err() || stdout.flush().is_err() {
            break;
        }
    }
    if let Some(mut host) = service.host {
        host.close();
    }
}
