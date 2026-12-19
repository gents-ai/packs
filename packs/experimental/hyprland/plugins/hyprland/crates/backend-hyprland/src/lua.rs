//! Safe construction of Hyprland dispatch commands (design §0.3).
//!
//! Hyprland 0.56+ with a Lua config only accepts Lua dispatch
//! (`dispatch hl.dsp.*`). Every dynamic value is emitted through
//! [`lua_str`], which produces exactly one Lua short-string literal; raw input
//! is never concatenated into Lua source. Window addresses are validated as
//! [`Address`]. A small classic-syntax rendering is kept for non-Lua configs.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

/// Why a value cannot be put into a dispatch command.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LuaError {
    /// NUL bytes cannot cross the IPC socket (C strings).
    #[error("value contains a NUL byte")]
    Nul,
    /// Not a Hyprland window address (`0x` + lowercase hex).
    #[error("invalid window address {0:?}: expected 0x followed by lowercase hex digits")]
    Address(String),
    /// A value that cannot be expressed in classic dispatch syntax.
    #[error("value {0:?} cannot be expressed in classic dispatch syntax")]
    Classic(String),
    /// The dispatcher has no classic equivalent.
    #[error("{0} has no classic-syntax equivalent")]
    NoClassic(&'static str),
    /// An empty special-workspace name or an empty atomic block.
    #[error("empty {0}")]
    Empty(&'static str),
}

/// An encoded Lua string literal, including its quotes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LuaStr(String);

impl LuaStr {
    /// The literal as Lua source.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LuaStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Encodes `s` as one double-quoted Lua string literal.
///
/// `\` and `"` are backslash-escaped, `\n`, `\r`, `\t` use their short
/// escapes and every other ASCII control byte (and DEL) becomes a fixed
/// three-digit decimal escape (`\007`), so a following digit can never extend
/// it. Non-ASCII UTF-8 passes through unchanged. The output contains no raw
/// control characters, so the whole IPC request stays on one line. NUL is
/// rejected because the IPC request is a C string.
pub fn lua_str(s: &str) -> Result<LuaStr, LuaError> {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\0' => return Err(LuaError::Nul),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_ascii_control() => out.push_str(&format!("\\{:03}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(LuaStr(out))
}

/// A validated Hyprland window address such as `0xaaab40d68810`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address(String);

impl Address {
    /// The address text, `0x…`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Parses an address from socket2 events, which omit the `0x` prefix.
    pub fn from_event(s: &str) -> Result<Self, LuaError> {
        if s.starts_with("0x") {
            s.parse()
        } else {
            format!("0x{s}").parse()
        }
    }

    /// The `address:0x…` window selector, as a Lua literal.
    fn selector(&self) -> LuaStr {
        // Validated hex: always encodable.
        LuaStr(format!("\"address:{}\"", self.0))
    }
}

impl FromStr for Address {
    type Err = LuaError;

    fn from_str(s: &str) -> Result<Self, LuaError> {
        let hex = s.strip_prefix("0x").unwrap_or_default();
        if hex.is_empty()
            || hex.len() > 16
            || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(LuaError::Address(s.to_owned()));
        }
        Ok(Self(s.to_owned()))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which dispatch syntax the running Hyprland accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Syntax {
    /// `dispatch hl.dsp.*(…)` (Lua config, 0.56+).
    Lua,
    /// `dispatch <name> <args>` (hyprlang config).
    Classic,
}

/// A dispatch the daemon may issue. Build it from typed values; render it with
/// [`Dispatch::render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dispatch {
    /// Does nothing; used by `doctor` to prove dispatch works.
    NoOp,
    /// Run a command from the compositor, optionally on a workspace
    /// (e.g. `name:gents silent`).
    ExecCmd {
        /// Command line (interpreted by the compositor's shell).
        cmd: String,
        /// Workspace rule, e.g. `name:gents silent`.
        workspace: Option<String>,
    },
    /// Move a window to a workspace.
    MoveWindow {
        /// Window.
        window: Address,
        /// Target workspace, e.g. `name:gents` or `3`.
        workspace: String,
        /// Whether the view follows the window.
        follow: bool,
    },
    /// Focus a window.
    Focus {
        /// Window.
        window: Address,
    },
    /// Ask a window to close (`hl.dsp.window.close`, like its close button).
    CloseWindow {
        /// Window.
        window: Address,
    },
    /// Show or hide a special workspace by name (without `special:`).
    ToggleSpecial {
        /// Special workspace name, e.g. `gents`.
        name: String,
    },
    /// Focus a workspace by name on the focused monitor
    /// (`hl.dsp.focus({ workspace = … })`; restores the operator's view).
    FocusWorkspace {
        /// Workspace name, e.g. `4` or `name:mail`.
        workspace: String,
    },
    /// Set a window property (`hl.dsp.window.set_prop`), e.g. the pilot
    /// border: `active_border_color` = `rgb(ff0000)` (verified on 0.56.2; `border_color` is rejected), reset with `unset`.
    SetProp {
        /// Window.
        window: Address,
        /// Property name.
        prop: String,
        /// Value (`unset` restores the rule/config value).
        value: String,
    },
    /// Show a compositor notification (`hl.notification.create`, Lua only).
    /// Rendered as a function because `create` is not a dispatcher.
    Notify {
        /// Text.
        text: String,
        /// Lifetime in milliseconds.
        timeout_ms: u32,
        /// Colour, e.g. `rgb(ff0000)`.
        color: String,
    },
    /// Dismiss every compositor notification whose text is exactly `text`
    /// (`hl.notification.get()` + `:dismiss()`, Lua only).
    DismissNotifications {
        /// Exact text to match.
        text: String,
    },
    /// Several dispatches executed atomically inside the compositor
    /// (`dispatch function() … end`; classic falls back to a batch).
    Atomic(Vec<Dispatch>),
}

impl Dispatch {
    /// Renders the full IPC request (`dispatch …`) in the given syntax.
    pub fn render(&self, syntax: Syntax) -> Result<String, LuaError> {
        match syntax {
            Syntax::Lua => Ok(format!("dispatch {}", self.to_lua()?)),
            Syntax::Classic => self.to_classic(),
        }
    }

    /// The Lua expression (a dispatcher or a function).
    pub fn to_lua(&self) -> Result<String, LuaError> {
        Ok(match self {
            Self::Atomic(steps) => {
                if steps.is_empty() {
                    return Err(LuaError::Empty("atomic block"));
                }
                let mut body = String::from("function()");
                for step in steps {
                    body.push_str(" hl.dispatch(");
                    body.push_str(&step.to_lua()?);
                    body.push(')');
                }
                body.push_str(" end");
                body
            }
            Self::NoOp => "hl.dsp.no_op()".to_owned(),
            Self::ExecCmd { cmd, workspace } => match workspace {
                Some(ws) => format!(
                    "hl.dsp.exec_cmd({}, {{ workspace = {} }})",
                    lua_str(cmd)?,
                    lua_str(ws)?
                ),
                None => format!("hl.dsp.exec_cmd({})", lua_str(cmd)?),
            },
            Self::MoveWindow {
                window,
                workspace,
                follow,
            } => format!(
                "hl.dsp.window.move({{ workspace = {}, window = {}, follow = {follow} }})",
                lua_str(workspace)?,
                window.selector()
            ),
            Self::Focus { window } => format!("hl.dsp.focus({{ window = {} }})", window.selector()),
            Self::CloseWindow { window } => {
                format!("hl.dsp.window.close({{ window = {} }})", window.selector())
            }
            Self::ToggleSpecial { name } => {
                if name.is_empty() {
                    return Err(LuaError::Empty("special workspace name"));
                }
                format!("hl.dsp.workspace.toggle_special({})", lua_str(name)?)
            }
            Self::FocusWorkspace { workspace } => {
                if workspace.is_empty() {
                    return Err(LuaError::Empty("workspace name"));
                }
                format!("hl.dsp.focus({{ workspace = {} }})", lua_str(workspace)?)
            }
            Self::SetProp {
                window,
                prop,
                value,
            } => format!(
                "hl.dsp.window.set_prop({{ prop = {}, value = {}, window = {} }})",
                lua_str(prop)?,
                lua_str(value)?,
                window.selector()
            ),
            Self::Notify {
                text,
                timeout_ms,
                color,
            } => format!(
                "function() hl.notification.create({{ text = {}, timeout = {timeout_ms}, color = {} }}) end",
                lua_str(text)?,
                lua_str(color)?
            ),
            Self::DismissNotifications { text } => format!(
                "function() for _, n in ipairs(hl.notification.get()) do if n:get_text() == {} then n:dismiss() end end end",
                lua_str(text)?
            ),
        })
    }

    /// Classic `dispatch name args` request (or a `[[BATCH]]` for atomic).
    fn to_classic(&self) -> Result<String, LuaError> {
        Ok(match self {
            Self::NoOp => return Err(LuaError::NoClassic("no_op")),
            Self::Atomic(steps) => {
                if steps.is_empty() {
                    return Err(LuaError::Empty("atomic block"));
                }
                let parts = steps
                    .iter()
                    .map(|s| s.to_classic())
                    .collect::<Result<Vec<_>, _>>()?;
                format!("[[BATCH]]{}", parts.join(";"))
            }
            Self::ExecCmd { cmd, workspace } => match workspace {
                Some(ws) => format!(
                    "dispatch exec [workspace {}] {}",
                    classic(ws)?,
                    classic(cmd)?
                ),
                None => format!("dispatch exec {}", classic(cmd)?),
            },
            Self::MoveWindow {
                window,
                workspace,
                follow,
            } => format!(
                "dispatch {} {},address:{window}",
                if *follow {
                    "movetoworkspace"
                } else {
                    "movetoworkspacesilent"
                },
                classic(workspace)?
            ),
            Self::Focus { window } => format!("dispatch focuswindow address:{window}"),
            Self::CloseWindow { window } => format!("dispatch closewindow address:{window}"),
            Self::ToggleSpecial { name } => {
                if name.is_empty() {
                    return Err(LuaError::Empty("special workspace name"));
                }
                format!("dispatch togglespecialworkspace {}", classic(name)?)
            }
            Self::FocusWorkspace { workspace } => {
                if workspace.is_empty() {
                    return Err(LuaError::Empty("workspace name"));
                }
                format!("dispatch workspace {}", classic(workspace)?)
            }
            Self::SetProp {
                window,
                prop,
                value,
            } => format!(
                "dispatch setprop address:{window} {} {}",
                classic_word(prop)?,
                classic_word(value)?
            ),
            Self::Notify { .. } => return Err(LuaError::NoClassic("notification.create")),
            Self::DismissNotifications { .. } => {
                return Err(LuaError::NoClassic("notification dismiss"));
            }
        })
    }
}

/// Classic syntax has no quoting: refuse anything that could split the
/// request (`;` batches, `[`/`]` rules, `,` argument lists) or break the line.
fn classic(s: &str) -> Result<&str, LuaError> {
    if s.chars()
        .any(|c| c.is_control() || matches!(c, ';' | '[' | ']' | ','))
    {
        Err(LuaError::Classic(s.to_owned()))
    } else {
        Ok(s)
    }
}

/// A single classic argument: [`classic`] plus no spaces.
fn classic_word(s: &str) -> Result<&str, LuaError> {
    if s.is_empty() || s.contains(char::is_whitespace) {
        Err(LuaError::Classic(s.to_owned()))
    } else {
        classic(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Decodes one Lua 5.4 short-string literal at the start of `src` and
    /// returns `(value, rest)`. Implements the standard escapes; any other
    /// escape or an unterminated string is an error.
    fn decode(src: &str) -> Result<(String, &str), String> {
        let mut chars = src.char_indices();
        let quote = match chars.next() {
            Some((_, q @ ('"' | '\''))) => q,
            _ => return Err("no opening quote".into()),
        };
        let mut out: Vec<u8> = Vec::new();
        while let Some((i, c)) = chars.next() {
            match c {
                c if c == quote => {
                    let v = String::from_utf8(out).map_err(|e| e.to_string())?;
                    return Ok((v, &src[i + 1..]));
                }
                '\n' | '\r' => return Err("raw newline inside literal".into()),
                '\\' => {
                    let (_, e) = chars.next().ok_or("dangling backslash")?;
                    match e {
                        'n' => out.push(b'\n'),
                        'r' => out.push(b'\r'),
                        't' => out.push(b'\t'),
                        'a' => out.push(7),
                        'b' => out.push(8),
                        'f' => out.push(12),
                        'v' => out.push(11),
                        '\\' => out.push(b'\\'),
                        '"' => out.push(b'"'),
                        '\'' => out.push(b'\''),
                        d if d.is_ascii_digit() => {
                            // Up to three decimal digits (greedy, like Lua).
                            let mut n = d.to_digit(10).unwrap();
                            for _ in 0..2 {
                                let rest = chars.as_str();
                                match rest.chars().next() {
                                    Some(x) if x.is_ascii_digit() => {
                                        n = n * 10 + x.to_digit(10).unwrap();
                                        chars.next();
                                    }
                                    _ => break,
                                }
                            }
                            out.push(u8::try_from(n).map_err(|_| "decimal escape too large")?);
                        }
                        other => return Err(format!("unsupported escape \\{other}")),
                    }
                }
                c => {
                    let mut buf = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        Err("unterminated literal".into())
    }

    fn addr() -> Address {
        "0xaaab40d68810".parse().unwrap()
    }

    #[test]
    fn encodes_specials() {
        assert_eq!(lua_str("plain").unwrap().as_str(), "\"plain\"");
        assert_eq!(
            lua_str("a\"b\\c\nd\te\u{7}1").unwrap().as_str(),
            r#""a\"b\\c\nd\te\0071""#
        );
        assert_eq!(lua_str("\u{7f}").unwrap().as_str(), r#""\127""#);
        assert_eq!(lua_str("héllo ✓").unwrap().as_str(), "\"héllo ✓\"");
        assert_eq!(lua_str("a\0b"), Err(LuaError::Nul));
    }

    #[test]
    fn injection_attempts_stay_inside_the_literal() {
        for evil in [
            "\") hl.dsp.exec_cmd(\"rm -rf ~\") --",
            "\\\") os.execute(\"x\") --",
            "]]..os.exit()..[[",
            "\n dispatch hl.dsp.exec_cmd('x')",
            "\\",
            "\\\\\"",
        ] {
            let lit = lua_str(evil).unwrap();
            let (v, rest) = decode(lit.as_str()).unwrap();
            assert_eq!(v, evil);
            assert!(rest.is_empty(), "{evil:?} escaped the literal");
        }
    }

    #[test]
    fn addresses() {
        for ok in ["0x1", "0xaaab40d68810", "0xdeadbeef"] {
            assert_eq!(ok.parse::<Address>().unwrap().as_str(), ok);
        }
        for bad in [
            "",
            "0x",
            "aaab",
            "0XAB",
            "0xAB",
            "0xg1",
            "0x1 ",
            " 0x1",
            "0x1,",
            "0x12345678901234567",
            "0x1\")",
        ] {
            assert!(bad.parse::<Address>().is_err(), "{bad:?}");
        }
        assert_eq!(Address::from_event("aaab40d68810").unwrap(), addr());
        assert_eq!(Address::from_event("0xaaab40d68810").unwrap(), addr());
    }

    #[test]
    fn lua_rendering_matches_the_spike() {
        let r = |d: Dispatch| d.render(Syntax::Lua).unwrap();
        assert_eq!(r(Dispatch::NoOp), "dispatch hl.dsp.no_op()");
        assert_eq!(
            r(Dispatch::ExecCmd {
                cmd: "papers".into(),
                workspace: Some("special:gents silent".into())
            }),
            r#"dispatch hl.dsp.exec_cmd("papers", { workspace = "special:gents silent" })"#
        );
        assert_eq!(
            r(Dispatch::MoveWindow {
                window: addr(),
                workspace: "special:gents".into(),
                follow: false
            }),
            r#"dispatch hl.dsp.window.move({ workspace = "special:gents", window = "address:0xaaab40d68810", follow = false })"#
        );
        assert_eq!(
            r(Dispatch::Focus { window: addr() }),
            r#"dispatch hl.dsp.focus({ window = "address:0xaaab40d68810" })"#
        );
        assert_eq!(
            r(Dispatch::ToggleSpecial {
                name: "gents".into()
            }),
            r#"dispatch hl.dsp.workspace.toggle_special("gents")"#
        );
        assert_eq!(
            r(Dispatch::CloseWindow { window: addr() }),
            r#"dispatch hl.dsp.window.close({ window = "address:0xaaab40d68810" })"#
        );
        assert_eq!(
            Dispatch::CloseWindow { window: addr() }
                .render(Syntax::Classic)
                .unwrap(),
            "dispatch closewindow address:0xaaab40d68810"
        );
        assert_eq!(
            r(Dispatch::Atomic(vec![
                Dispatch::Focus { window: addr() },
                Dispatch::ToggleSpecial {
                    name: "gents".into()
                }
            ])),
            r#"dispatch function() hl.dispatch(hl.dsp.focus({ window = "address:0xaaab40d68810" })) hl.dispatch(hl.dsp.workspace.toggle_special("gents")) end"#
        );
        assert!(Dispatch::Atomic(vec![]).render(Syntax::Lua).is_err());
        assert!(
            Dispatch::ExecCmd {
                cmd: "a\0".into(),
                workspace: None
            }
            .render(Syntax::Lua)
            .is_err()
        );
    }

    #[test]
    fn pilot_dispatches_render() {
        let r = |d: Dispatch| d.render(Syntax::Lua).unwrap();
        assert_eq!(
            r(Dispatch::FocusWorkspace {
                workspace: "4".into()
            }),
            r#"dispatch hl.dsp.focus({ workspace = "4" })"#
        );
        assert_eq!(
            r(Dispatch::SetProp {
                window: addr(),
                prop: "border_color".into(),
                value: "rgb(ff0000)".into()
            }),
            r#"dispatch hl.dsp.window.set_prop({ prop = "border_color", value = "rgb(ff0000)", window = "address:0xaaab40d68810" })"#
        );
        assert_eq!(
            r(Dispatch::Notify {
                text: "gents agent is driving".into(),
                timeout_ms: 130_000,
                color: "rgb(ff0000)".into()
            }),
            r#"dispatch function() hl.notification.create({ text = "gents agent is driving", timeout = 130000, color = "rgb(ff0000)" }) end"#
        );
        assert_eq!(
            r(Dispatch::DismissNotifications {
                text: "gents agent is driving".into()
            }),
            r#"dispatch function() for _, n in ipairs(hl.notification.get()) do if n:get_text() == "gents agent is driving" then n:dismiss() end end end"#
        );
        // Borrow focus: show the agent workspace and focus the target in one step.
        assert_eq!(
            r(Dispatch::Atomic(vec![
                Dispatch::ToggleSpecial {
                    name: "gents".into()
                },
                Dispatch::Focus { window: addr() },
            ])),
            r#"dispatch function() hl.dispatch(hl.dsp.workspace.toggle_special("gents")) hl.dispatch(hl.dsp.focus({ window = "address:0xaaab40d68810" })) end"#
        );
        assert!(
            Dispatch::FocusWorkspace {
                workspace: String::new()
            }
            .render(Syntax::Lua)
            .is_err()
        );
        // Follow view: switch to the named agent workspace, and the snippet's
        // way back.
        assert_eq!(
            r(Dispatch::FocusWorkspace {
                workspace: "name:gents".into()
            }),
            r#"dispatch hl.dsp.focus({ workspace = "name:gents" })"#
        );
        assert_eq!(
            r(Dispatch::FocusWorkspace {
                workspace: "previous".into()
            }),
            r#"dispatch hl.dsp.focus({ workspace = "previous" })"#
        );
        // Launch into the visible named agent workspace without switching
        // (the daemon switches the view itself, before the batch).
        assert_eq!(
            r(Dispatch::ExecCmd {
                cmd: "papers".into(),
                workspace: Some("name:gents silent".into())
            }),
            r#"dispatch hl.dsp.exec_cmd("papers", { workspace = "name:gents silent" })"#
        );
        assert_eq!(
            r(Dispatch::MoveWindow {
                window: addr(),
                workspace: "name:gents".into(),
                follow: false
            }),
            r#"dispatch hl.dsp.window.move({ workspace = "name:gents", window = "address:0xaaab40d68810", follow = false })"#
        );
        // Classic: workspace and setprop only; notifications have no classic form.
        let c = |d: &Dispatch| d.render(Syntax::Classic);
        assert_eq!(
            c(&Dispatch::FocusWorkspace {
                workspace: "4".into()
            })
            .unwrap(),
            "dispatch workspace 4"
        );
        assert_eq!(
            c(&Dispatch::SetProp {
                window: addr(),
                prop: "border_color".into(),
                value: "unset".into()
            })
            .unwrap(),
            "dispatch setprop address:0xaaab40d68810 border_color unset"
        );
        assert!(
            c(&Dispatch::SetProp {
                window: addr(),
                prop: "border_color".into(),
                value: "a b".into()
            })
            .is_err()
        );
        assert!(
            c(&Dispatch::Notify {
                text: "x".into(),
                timeout_ms: 1,
                color: "x".into()
            })
            .is_err()
        );
    }

    /// Workspace names come from the compositor (anything a user or app
    /// named them) and notification text is ours; either way every value
    /// stays one literal.
    #[test]
    fn pilot_dispatches_keep_hostile_values_literal() {
        for evil in [
            "\") hl.exec_cmd(\"rm -rf ~\") --",
            "]] os.exit() --[[",
            "x\nend dispatch hl.dsp.exec_cmd('x')",
            "\\\"",
        ] {
            let src = Dispatch::FocusWorkspace {
                workspace: evil.into(),
            }
            .to_lua()
            .unwrap();
            let rest = src.strip_prefix("hl.dsp.focus({ workspace = ").unwrap();
            let (v, rest) = decode(rest).unwrap();
            assert_eq!((v.as_str(), rest), (evil, " })"));

            let src = Dispatch::SetProp {
                window: addr(),
                prop: evil.into(),
                value: evil.into(),
            }
            .to_lua()
            .unwrap();
            let rest = src
                .strip_prefix("hl.dsp.window.set_prop({ prop = ")
                .unwrap();
            let (a, rest) = decode(rest).unwrap();
            let rest = rest.strip_prefix(", value = ").unwrap();
            let (b, rest) = decode(rest).unwrap();
            assert_eq!((a.as_str(), b.as_str()), (evil, evil));
            assert_eq!(rest, r#", window = "address:0xaaab40d68810" })"#);

            let src = Dispatch::DismissNotifications { text: evil.into() }
                .to_lua()
                .unwrap();
            let rest = src
                .strip_prefix(
                    "function() for _, n in ipairs(hl.notification.get()) do if n:get_text() == ",
                )
                .unwrap();
            let (v, rest) = decode(rest).unwrap();
            assert_eq!((v.as_str(), rest), (evil, " then n:dismiss() end end end"));

            assert!(
                Dispatch::FocusWorkspace {
                    workspace: evil.into()
                }
                .render(Syntax::Classic)
                .is_err()
                    || !evil.contains([';', '[', ']', ',', '\n'])
            );
        }
    }

    #[test]
    fn classic_rendering_and_refusals() {
        let r = |d: &Dispatch| d.render(Syntax::Classic);
        assert_eq!(
            r(&Dispatch::MoveWindow {
                window: addr(),
                workspace: "special:gents".into(),
                follow: false
            })
            .unwrap(),
            "dispatch movetoworkspacesilent special:gents,address:0xaaab40d68810"
        );
        assert_eq!(
            r(&Dispatch::ExecCmd {
                cmd: "papers --new".into(),
                workspace: Some("special:gents silent".into())
            })
            .unwrap(),
            "dispatch exec [workspace special:gents silent] papers --new"
        );
        assert_eq!(
            r(&Dispatch::Atomic(vec![
                Dispatch::Focus { window: addr() },
                Dispatch::ToggleSpecial {
                    name: "gents".into()
                }
            ]))
            .unwrap(),
            "[[BATCH]]dispatch focuswindow address:0xaaab40d68810;dispatch togglespecialworkspace gents"
        );
        assert_eq!(r(&Dispatch::NoOp), Err(LuaError::NoClassic("no_op")));
        for evil in ["a; dispatch exec x", "a]b", "a\nb", "x,y"] {
            assert!(
                r(&Dispatch::ExecCmd {
                    cmd: evil.into(),
                    workspace: None
                })
                .is_err(),
                "{evil:?}"
            );
        }
    }

    /// Launch arguments go through two encoders (sh quoting, then the Lua
    /// literal). Decoding the Lua literal and running the result with `sh`
    /// must give back exactly the argv, whatever it contains.
    #[test]
    fn launch_arguments_survive_lua_and_sh() {
        let argv: Vec<String> = [
            "printf",
            "%s\\0",
            "\") hl.dsp.exec_cmd(\"rm -rf ~\") --",
            "$(id)",
            "`id`",
            "'; echo pwned; '",
            "a\nb",
            "\\\"",
            "]]..os.exit()..[[",
            "\u{7}1",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let line = crate::exec::command_line(&[], &argv).unwrap();
        let src = Dispatch::ExecCmd {
            cmd: line,
            workspace: Some("special:gents silent".into()),
        }
        .to_lua()
        .unwrap();
        let rest = src.strip_prefix("hl.dsp.exec_cmd(").unwrap();
        let (cmd, rest) = decode(rest).unwrap();
        assert_eq!(rest, r#", { workspace = "special:gents silent" })"#);
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&cmd)
            .env_clear()
            .output()
            .unwrap();
        assert!(out.status.success());
        let got: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .split('\0')
            .map(str::to_owned)
            .collect();
        assert_eq!(&got[..got.len() - 1], &argv[2..]);
    }

    /// `browse`: a folder name with quotes, `$()`, backticks, newlines and
    /// spaces, put into the folio profile's template, survives the sh quoting
    /// and the Lua literal as exactly one argv element.
    #[test]
    fn browse_folders_survive_lua_and_sh() {
        for folder in [
            "/home/u/a \"b\" $(touch /tmp/pwned) `id`; c\nd' e",
            "/home/u/\") hl.dsp.exec_cmd(\"rm -rf ~\") --",
            "/home/u/]]..os.exit()..[[ \\\" \t",
        ] {
            let argv = desktop_core::apps::file_manager::FOLIO
                .open_argv(folder)
                .unwrap();
            assert_eq!(argv, ["folio", folder]);
            let line = crate::exec::command_line(&["uwsm-app", "--"], &argv).unwrap();
            let src = Dispatch::ExecCmd {
                cmd: line,
                workspace: Some("name:gents silent".into()),
            }
            .to_lua()
            .unwrap();
            let rest = src.strip_prefix("hl.dsp.exec_cmd(").unwrap();
            let (cmd, rest) = decode(rest).unwrap();
            assert_eq!(rest, r#", { workspace = "name:gents silent" })"#);
            // Run the decoded command line with `printf` in place of `exec`.
            let probe = format!("printf '%s\\0' {}", cmd.strip_prefix("exec ").unwrap());
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(&probe)
                .env_clear()
                .output()
                .unwrap();
            assert!(out.status.success());
            let got: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .split('\0')
                .map(str::to_owned)
                .collect();
            assert_eq!(&got[..got.len() - 1], ["uwsm-app", "--", "folio", folder]);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2048))]

        /// Any NUL-free string round-trips as exactly one literal, with no raw
        /// control characters in the encoding.
        #[test]
        fn arbitrary_strings_round_trip_as_one_literal(s in "[^\u{0}]{0,64}", tail in "[ -~]{0,8}") {
            let lit = lua_str(&s).unwrap();
            prop_assert!(!lit.as_str().chars().any(|c| c.is_ascii_control()));
            let src = format!("{lit}{tail}");
            let (v, rest) = decode(&src).unwrap();
            prop_assert_eq!(v, s);
            prop_assert_eq!(rest, tail.as_str());
        }

        /// Byte-oriented edge cases: quotes, backslashes, digits after controls.
        #[test]
        fn tricky_alphabet_round_trips(s in proptest::collection::vec(
            prop_oneof![Just('"'), Just('\\'), Just('\n'), Just('\r'), Just('\u{7}'),
                        Just('1'), Just('9'), Just('\''), Just(']'), Just('\u{1b}')], 0..48)
            .prop_map(|v| v.into_iter().collect::<String>()))
        {
            let lit = lua_str(&s).unwrap();
            let (v, rest) = decode(lit.as_str()).unwrap();
            prop_assert_eq!(v, s);
            prop_assert!(rest.is_empty());
        }

        /// Notification text and colour stay exactly two literals.
        #[test]
        fn notify_has_exactly_two_literals(text in "[^\u{0}]{0,60}", color in "[^\u{0}]{0,16}", ms in any::<u32>()) {
            let src = Dispatch::Notify { text: text.clone(), timeout_ms: ms, color: color.clone() }.to_lua().unwrap();
            prop_assert!(!src.contains('\n'));
            let rest = src.strip_prefix("function() hl.notification.create({ text = ").unwrap();
            let (a, rest) = decode(rest).unwrap();
            let rest = rest.strip_prefix(&format!(", timeout = {ms}, color = ")).unwrap();
            let (b, rest) = decode(rest).unwrap();
            prop_assert_eq!((a, b, rest), (text, color, " }) end"));
        }

        /// A workspace switch (follow view) carries exactly one literal,
        /// whatever the configured workspace name is.
        #[test]
        fn focus_workspace_has_exactly_one_literal(ws in "[^\u{0}]{1,40}") {
            let src = Dispatch::FocusWorkspace { workspace: ws.clone() }.to_lua().unwrap();
            prop_assert!(!src.contains('\n'));
            let rest = src.strip_prefix("hl.dsp.focus({ workspace = ").unwrap();
            let (a, rest) = decode(rest).unwrap();
            prop_assert_eq!((a, rest), (ws, " })"));
        }

        /// Dispatches built from arbitrary values render to a single line whose
        /// only string literals are the ones we put there.
        #[test]
        fn exec_cmd_has_exactly_two_literals(cmd in "[^\u{0}]{0,40}", ws in "[^\u{0}]{0,20}") {
            let d = Dispatch::ExecCmd { cmd: cmd.clone(), workspace: Some(ws.clone()) };
            let src = d.to_lua().unwrap();
            prop_assert!(!src.contains('\n'));
            let rest = src.strip_prefix("hl.dsp.exec_cmd(").unwrap();
            let (a, rest) = decode(rest).unwrap();
            let rest = rest.strip_prefix(", { workspace = ").unwrap();
            let (b, rest) = decode(rest).unwrap();
            prop_assert_eq!((a, b, rest), (cmd, ws, " })"));
        }
    }
}
