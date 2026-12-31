#![forbid(unsafe_code)]

//! The rules that a debug launch must pass before a process starts.

use std::path::Path;

/// The debug adapter that a file extension selects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DebugAdapter {
    Python,
    Go,
    Bash,
}

impl DebugAdapter {
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            "sh" | "bash" => Some(Self::Bash),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Go => "go",
            Self::Bash => "bash",
        }
    }
}

/// Checks the file and arguments and returns the adapter for them.
///
/// `bash-debug-adapter` puts its path and arguments into a shell command, so Bash takes only
/// characters without a meaning there.
pub fn validate_launch(path: &Path, args: &[String]) -> Result<DebugAdapter, &'static str> {
    let adapter = DebugAdapter::from_path(path).ok_or("Expected .py, .go, .sh or .bash")?;
    let bash = adapter == DebugAdapter::Bash;
    if bash && !path.to_string_lossy().chars().all(is_bash_path_character) {
        return Err("bash-debug-adapter requires a simple path without shell metacharacters");
    }
    if args.iter().any(|arg| arg.contains(['\0', '\r', '\n'])) {
        return Err("Expected single-line arguments");
    }
    let is_plain = |character| is_bash_path_character(character) || ":=@ ".contains(character);
    if bash && !args.iter().all(|arg| arg.chars().all(is_plain)) {
        return Err("Unsupported metacharacter in Bash arguments");
    }
    Ok(adapter)
}

fn is_bash_path_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || "_./+-".contains(character)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(path: &str, args: &[&str]) -> Result<DebugAdapter, &'static str> {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        validate_launch(Path::new(path), &args)
    }

    #[test]
    fn the_extension_selects_the_adapter() {
        for (path, adapter) in [
            ("/w/demo.py", Some(DebugAdapter::Python)),
            ("/w/демо файл.go", Some(DebugAdapter::Go)),
            ("/w/demo.sh", Some(DebugAdapter::Bash)),
            ("/w/a.b.bash", Some(DebugAdapter::Bash)),
            ("/w/.bash", None),
            ("/w/demo.rs", None),
            ("/w/demo.py/notes", None),
            ("/w/demo", None),
        ] {
            assert_eq!(launch(path, &[]).ok(), adapter, "{path}");
        }
    }

    #[test]
    fn bash_refuses_what_a_shell_would_interpret() {
        for args in [&[][..], &["--answer=41", "a b", "user@host:/p+q"]] {
            assert!(launch("/w/demo.sh", args).is_ok());
        }
        for arg in ["$(id)", "`id`", "a;b", "a'b", "a\\b", "a|b", "*", "привет"] {
            assert!(launch("/w/demo.sh", &[arg]).is_err(), "{arg}");
            assert!(launch("/w/demo.py", &[arg]).is_ok(), "{arg}");
        }
        for path in ["/w/my file.sh", "/w/$(id).sh", "/w/демо.sh"] {
            assert!(launch(path, &[]).is_err(), "{path}");
        }
    }

    #[test]
    fn no_adapter_takes_an_argument_of_several_lines() {
        for path in ["/w/demo.py", "/w/demo.go", "/w/demo.sh"] {
            for arg in ["a\nb", "a\r", "a\0"] {
                assert!(launch(path, &["ok", arg]).is_err(), "{path} {arg:?}");
            }
        }
    }
}
