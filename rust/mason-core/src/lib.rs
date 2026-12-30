#![forbid(unsafe_code)]

//! Pure request validation and debugger state for the OpenCode Mason plugin.
//!
//! Neovim process management, permission prompts, LSP/DAP JSON transport, and
//! the Lua bridges stay in the JavaScript host until OpenCode exposes a
//! supported native plugin ABI. These deterministic contracts can be reused by
//! a future native adapter without touching the filesystem or starting a
//! process.

/// Operations accepted by the LSP tool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LspOperation {
    Diagnostics,
    DocumentSymbol,
    Hover,
    Definition,
    References,
    Implementation,
    TypeDefinition,
}

impl LspOperation {
    /// Parses the operation name supplied by the OpenCode tool input.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "diagnostics" => Some(Self::Diagnostics),
            "documentSymbol" => Some(Self::DocumentSymbol),
            "hover" => Some(Self::Hover),
            "definition" => Some(Self::Definition),
            "references" => Some(Self::References),
            "implementation" => Some(Self::Implementation),
            "typeDefinition" => Some(Self::TypeDefinition),
            _ => None,
        }
    }

    /// Whether the operation needs a one-based source position.
    pub const fn requires_position(self) -> bool {
        !matches!(self, Self::Diagnostics | Self::DocumentSymbol)
    }
}

/// A validated LSP position in the source file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LspPosition {
    /// Zero-based source line sent to LSP.
    pub line: usize,
    /// Zero-based Unicode scalar offset before host encoding conversion.
    pub utf32_column: usize,
}

/// Validates the same one-based line and Unicode character column as the host.
///
/// The caller supplies the source line because reading the file belongs to the
/// permission-aware JavaScript adapter. A position at end-of-line is accepted.
pub fn lsp_position(
    line: Option<usize>,
    column: Option<usize>,
    source_line: Option<&str>,
) -> Option<LspPosition> {
    let line = line?;
    let column = column?;
    let source_line = source_line?;
    if line == 0 || column == 0 || column - 1 > source_line.chars().count() {
        return None;
    }
    Some(LspPosition {
        line: line - 1,
        utf32_column: column - 1,
    })
}

/// Checks that a resolved regular file remains below the session directory.
///
/// `relative` must be produced from real paths by the host. Symlink resolution
/// and the regular-file check intentionally remain outside this pure function.
pub fn project_file_allowed(relative: &str, regular_file: bool) -> bool {
    regular_file
        && !relative.is_empty()
        && relative != ".."
        && !relative.starts_with("../")
        && !relative.starts_with('/')
}

/// Debugging actions accepted by the DAP tool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DebugAction {
    Launch,
    Status,
    Stack,
    Variables,
    Next,
    StepIn,
    StepOut,
    Continue,
    Stop,
}

impl DebugAction {
    /// Parses the action name supplied by the OpenCode tool input.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "launch" => Some(Self::Launch),
            "status" => Some(Self::Status),
            "stack" => Some(Self::Stack),
            "variables" => Some(Self::Variables),
            "next" => Some(Self::Next),
            "stepIn" => Some(Self::StepIn),
            "stepOut" => Some(Self::StepOut),
            "continue" => Some(Self::Continue),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

/// Supported file adapters selected by the JavaScript host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DebugAdapter {
    Python,
    Go,
    Bash,
}

impl DebugAdapter {
    /// Selects an adapter using Node's extension semantics for this plugin.
    pub fn from_path(path: &str) -> Option<Self> {
        let extension = node_extension(path)?;
        match extension {
            ".py" => Some(Self::Python),
            ".go" => Some(Self::Go),
            ".sh" | ".bash" => Some(Self::Bash),
            _ => None,
        }
    }

    /// Whether the adapter applies the restrictive Bash path and argument rules.
    pub const fn is_bash(self) -> bool {
        matches!(self, Self::Bash)
    }
}

fn node_extension(path: &str) -> Option<&str> {
    let basename = path.rsplit('/').next()?;
    let dot = basename.rfind('.')?;
    if dot == 0 && !basename[1..].contains('.') {
        return None;
    }
    Some(&basename[dot..])
}

/// Reasons a DAP launch request is rejected before a process starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchError {
    UnsupportedFile,
    BashPath,
    ArgumentControlCharacter,
    BashArgument,
    TooManyArguments,
    TooManyBreakpoints,
    InvalidBreakpoint,
}

/// Validates the pure part of the DAP launch request.
pub fn validate_launch(
    path: &str,
    adapter: DebugAdapter,
    args: &[&str],
    breakpoints: &[usize],
) -> Result<(), LaunchError> {
    if DebugAdapter::from_path(path) != Some(adapter) {
        return Err(LaunchError::UnsupportedFile);
    }
    if args.len() > 64 {
        return Err(LaunchError::TooManyArguments);
    }
    if breakpoints.len() > 64 {
        return Err(LaunchError::TooManyBreakpoints);
    }
    if adapter.is_bash() && !path.chars().all(is_bash_path_character) {
        return Err(LaunchError::BashPath);
    }
    if args.iter().any(|argument| {
        argument
            .chars()
            .any(|character| matches!(character, '\0' | '\r' | '\n'))
    }) {
        return Err(LaunchError::ArgumentControlCharacter);
    }
    if adapter.is_bash()
        && args
            .iter()
            .any(|argument| !argument.chars().all(is_bash_argument_character))
    {
        return Err(LaunchError::BashArgument);
    }
    if breakpoints.contains(&0) {
        return Err(LaunchError::InvalidBreakpoint);
    }
    Ok(())
}

fn is_bash_path_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '/' | '+' | '-')
}

fn is_bash_argument_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '_' | '.' | '/' | ':' | '=' | '+' | '@' | ' ' | '-'
        )
}

/// Observable states of one debugger host.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DebugState {
    #[default]
    Idle,
    Running,
    Stopped,
    Ended,
}

/// Events used to advance a debugger state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DebugEvent {
    Launch,
    Running,
    Stopped,
    Ended,
    Closed,
}

/// Explicit debugger state machine kept independent of process transport.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DebugSession {
    state: DebugState,
}

impl DebugSession {
    /// Returns the current externally visible state.
    pub const fn state(self) -> DebugState {
        self.state
    }

    /// Whether a new launch can replace this session.
    pub const fn can_launch(self) -> bool {
        matches!(self.state, DebugState::Idle)
    }

    /// Applies one host lifecycle event.
    pub fn apply(&mut self, event: DebugEvent) {
        self.state = match event {
            DebugEvent::Launch => DebugState::Running,
            DebugEvent::Running => DebugState::Running,
            DebugEvent::Stopped => DebugState::Stopped,
            DebugEvent::Ended => DebugState::Ended,
            DebugEvent::Closed => DebugState::Idle,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_supported_lsp_operations() {
        let names = [
            "diagnostics",
            "documentSymbol",
            "hover",
            "definition",
            "references",
            "implementation",
            "typeDefinition",
        ];
        assert_eq!(
            names
                .map(LspOperation::from_name)
                .into_iter()
                .flatten()
                .count(),
            7
        );
        assert!(!LspOperation::Diagnostics.requires_position());
        assert!(!LspOperation::DocumentSymbol.requires_position());
        assert!(LspOperation::Definition.requires_position());
        assert_eq!(LspOperation::from_name("unknown"), None);
    }

    #[test]
    fn validates_unicode_positions_at_line_end() {
        assert_eq!(
            lsp_position(Some(2), Some(3), Some("🙂a")),
            Some(LspPosition {
                line: 1,
                utf32_column: 2
            })
        );
        assert_eq!(lsp_position(Some(2), Some(4), Some("🙂a")), None);
        assert_eq!(lsp_position(Some(0), Some(1), Some("a")), None);
        assert_eq!(lsp_position(Some(1), Some(1), None), None);
    }

    #[test]
    fn keeps_resolved_files_inside_the_session() {
        assert!(project_file_allowed("demo.py", true));
        assert!(!project_file_allowed("../demo.py", true));
        assert!(!project_file_allowed("..", true));
        assert!(!project_file_allowed("/tmp/demo.py", true));
        assert!(!project_file_allowed("demo.py", false));
    }

    #[test]
    fn selects_the_same_debug_adapters_as_the_host() {
        assert_eq!(
            DebugAdapter::from_path("demo.py"),
            Some(DebugAdapter::Python)
        );
        assert_eq!(DebugAdapter::from_path("demo.go"), Some(DebugAdapter::Go));
        assert_eq!(DebugAdapter::from_path("demo.sh"), Some(DebugAdapter::Bash));
        assert_eq!(
            DebugAdapter::from_path("demo.bash"),
            Some(DebugAdapter::Bash)
        );
        assert_eq!(DebugAdapter::from_path(".bash"), None);
        assert_eq!(DebugAdapter::from_path("demo.rs"), None);
    }

    #[test]
    fn validates_launch_boundaries_without_starting_a_process() {
        assert!(validate_launch("/work/demo.py", DebugAdapter::Python, &[], &[1, 2]).is_ok());
        assert!(validate_launch("demo.sh", DebugAdapter::Bash, &["--answer", "41"], &[3]).is_ok());
        assert_eq!(
            validate_launch("demo.sh", DebugAdapter::Bash, &["$(danger)"], &[3]),
            Err(LaunchError::BashArgument)
        );
        assert_eq!(
            validate_launch("demo.sh", DebugAdapter::Bash, &["ok\nno"], &[3]),
            Err(LaunchError::ArgumentControlCharacter)
        );
        assert_eq!(
            validate_launch("demo.sh", DebugAdapter::Bash, &[], &[0]),
            Err(LaunchError::InvalidBreakpoint)
        );
    }

    #[test]
    fn keeps_debugger_lifecycle_explicit() {
        let mut session = DebugSession::default();
        assert!(session.can_launch());
        session.apply(DebugEvent::Launch);
        assert_eq!(session.state(), DebugState::Running);
        assert!(!session.can_launch());
        session.apply(DebugEvent::Stopped);
        assert_eq!(session.state(), DebugState::Stopped);
        session.apply(DebugEvent::Ended);
        assert_eq!(session.state(), DebugState::Ended);
        session.apply(DebugEvent::Closed);
        assert_eq!(session.state(), DebugState::Idle);
        assert!(session.can_launch());
    }
}
