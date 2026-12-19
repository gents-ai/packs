//! Command lines for `hl.dsp.exec_cmd` (design §0.4, §0.8).
//!
//! Hyprland runs an `exec_cmd` string with `/bin/sh -c`, from the compositor
//! (outside any agent sandbox). The daemon never wants shell semantics: it
//! builds an argv (from a `.desktop` `Exec` key, field codes dropped) and
//! every element is put into POSIX single quotes here, so the shell sees
//! exactly one word per argument and expands nothing. The resulting string is
//! then encoded as a Lua literal by [`crate::lua_str`] inside
//! [`crate::Dispatch::ExecCmd`]: two independent layers, each total.

use std::path::Path;

use thiserror::Error;

/// Why an argv cannot become a command line.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExecError {
    /// No program.
    #[error("empty command")]
    Empty,
    /// NUL cannot be passed in an argument.
    #[error("argument contains a NUL byte")]
    Nul,
}

/// Quotes one argument for POSIX `sh`: `'…'`, with `'` written as `'\''`.
/// Inside single quotes `sh` interprets nothing (no `$`, `` ` ``, `\`, globs
/// or word splitting), and newlines are literal.
pub fn sh_quote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for c in arg.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Joins `argv` into a `sh -c` command line that runs exactly `argv`,
/// optionally behind `prefix` (e.g. `["uwsm-app", "--"]`). `exec` replaces
/// the shell so the app is the process Hyprland spawned.
pub fn command_line(prefix: &[&str], argv: &[String]) -> Result<String, ExecError> {
    if argv.first().is_none_or(|p| p.is_empty()) {
        return Err(ExecError::Empty);
    }
    let mut out = String::from("exec");
    for a in prefix
        .iter()
        .copied()
        .chain(argv.iter().map(String::as_str))
    {
        if a.contains('\0') {
            return Err(ExecError::Nul);
        }
        out.push(' ');
        out.push_str(&sh_quote(a));
    }
    Ok(out)
}

/// True when `program` is an executable file in one of the `PATH` entries
/// (or in `/usr/bin` and `/bin` when `PATH` is unset).
pub fn on_path(program: &str, path: Option<&str>) -> bool {
    let path = path.unwrap_or("/usr/local/bin:/usr/bin:/bin");
    path.split(':')
        .filter(|d| !d.is_empty())
        .any(|d| is_executable(&Path::new(d).join(program)))
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Runs `sh -c <line>` where the line's program is replaced by `printf`
    /// printing every argument NUL-terminated, and returns the arguments
    /// (at least one: `printf` with no argument still prints the format once).
    fn sh_args(args: &[String]) -> Vec<String> {
        let mut argv = vec!["printf".to_owned(), "%s\\0".to_owned()];
        argv.extend(args.iter().cloned());
        let line = command_line(&[], &argv).unwrap();
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&line)
            .env_clear()
            .env("HOME", "/nonexistent-home")
            .output()
            .unwrap();
        assert!(out.status.success(), "{line}: {out:?}");
        let s = String::from_utf8(out.stdout).unwrap();
        let mut v: Vec<String> = s.split('\0').map(str::to_owned).collect();
        assert_eq!(v.pop().as_deref(), Some(""));
        v
    }

    #[test]
    fn quoting_basics() {
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(
            command_line(&["uwsm-app", "--"], &["pinta".into()]).unwrap(),
            "exec 'uwsm-app' '--' 'pinta'"
        );
        assert_eq!(command_line(&[], &[]), Err(ExecError::Empty));
        assert_eq!(command_line(&[], &["".into()]), Err(ExecError::Empty));
        assert_eq!(
            command_line(&[], &["a".into(), "b\0".into()]),
            Err(ExecError::Nul)
        );
    }

    #[test]
    fn shell_sees_exact_arguments() {
        let nasty: Vec<String> = [
            "$(touch /tmp/pwned)",
            "`id`",
            "a; rm -rf ~",
            "' ; echo injected '",
            "\"double\" and \\backslash\\",
            "*",
            "~",
            "$HOME",
            "line\nbreak",
            "tab\there",
            "",
            "ünïcode ✓",
            "a | sh",
            "&& reboot",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert_eq!(sh_args(&nasty), nasty);
    }

    #[test]
    fn on_path_finds_sh() {
        assert!(on_path("sh", Some("/nonexistent:/bin:/usr/bin")));
        assert!(!on_path("sh", Some("/nonexistent")));
        assert!(!on_path("definitely-not-a-program-xyz", None));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn any_argument_survives_the_shell(args in proptest::collection::vec("[^\\x00]{0,24}", 1..5)) {
            prop_assert_eq!(sh_args(&args), args);
        }
    }
}
