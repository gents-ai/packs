//! The `act.lines` command language (design §5).
//!
//! One command per line. Verbs and keywords are case-insensitive; `wN`, `#N`
//! and `@x,y` are exact. Text arguments are double-quoted with the escapes
//! `\"`, `\\`, `\n`, `\t` and `\r`. [`Command`]'s `Display` prints the
//! canonical form, which parses back to the same command.
//!
//! ```text
//! press #N | focus #N | select #N | check #N
//! set #N "text" | insert #N "text" | value #N <number>
//! scroll #N up|down [n]
//! key <chord> [to wN]
//! type "text"
//! click @x,y [left|right|middle] [double] | drag @x,y @x,y | move @x,y | wheel @x,y <dy>
//! launch "app"
//! browse "folder"
//! window wN to agent|<workspace>
//! show agent | hide agent
//! close wN
//! wait <ms> | wait for #N | wait for title "text"
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::coords::ImagePoint;
use crate::protocol::{ElementRef, Mode, WindowRef};

/// Most lines per `act` call.
pub const MAX_LINES: usize = 32;
/// Longest accepted line, in characters (fits a maximal text with escapes).
pub const MAX_LINE_CHARS: usize = 4_200;
/// Longest decoded text for `type`, `set` and `insert`.
pub const MAX_TEXT_CHARS: usize = 2_000;
/// Longest `launch` target or `wait for title` text.
pub const MAX_NAME_CHARS: usize = 200;
/// Longest workspace name.
pub const MAX_WORKSPACE_CHARS: usize = 64;
/// Longest single `wait <ms>`.
pub const MAX_WAIT_MS: u32 = 30_000;
/// Daemon-side `act` deadline; the sum of `wait <ms>` lines must fit in it.
pub const ACT_DEADLINE_MS: u32 = 60_000;
/// Largest `scroll` repeat count.
pub const MAX_SCROLL: u32 = 50;
/// Largest absolute `wheel` delta (notches).
pub const MAX_WHEEL: i32 = 50;
/// Largest absolute `value`.
pub const MAX_VALUE_ABS: f64 = 1e12;

const VERBS: &str = "press, focus, set, insert, select, check, value, scroll, key, type, click, drag, move, wheel, launch, browse, window, show, hide, close, wait";

// ---------------------------------------------------------------- chords

/// Modifier set of a [`Chord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Mods(u8);

impl Mods {
    /// No modifiers.
    pub const NONE: Mods = Mods(0);
    /// Control.
    pub const CTRL: Mods = Mods(1);
    /// Alt (Mod1).
    pub const ALT: Mods = Mods(2);
    /// Shift.
    pub const SHIFT: Mods = Mods(4);
    /// Super (Mod4, logo).
    pub const SUPER: Mods = Mods(8);

    const ORDER: [(Mods, &'static str); 4] = [
        (Self::CTRL, "ctrl"),
        (Self::ALT, "alt"),
        (Self::SHIFT, "shift"),
        (Self::SUPER, "super"),
    ];

    /// Union.
    pub const fn with(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }

    /// True when every modifier in `other` is set.
    pub const fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }

    /// True when no modifier is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Converts an xkb/Hyprland modifier mask (SHIFT=1, CTRL=4, ALT=8, SUPER=64);
    /// lock and other modifiers are ignored.
    pub const fn from_xkb_mask(mask: u32) -> Mods {
        let mut m = 0;
        if mask & 1 != 0 {
            m |= Self::SHIFT.0;
        }
        if mask & 4 != 0 {
            m |= Self::CTRL.0;
        }
        if mask & 8 != 0 {
            m |= Self::ALT.0;
        }
        if mask & 64 != 0 {
            m |= Self::SUPER.0;
        }
        Mods(m)
    }
}

const MOD_ALIASES: &[(Mods, &[&str])] = &[
    (Mods::CTRL, &["ctrl", "control", "ctl"]),
    (Mods::ALT, &["alt", "mod1", "option", "opt"]),
    (Mods::SHIFT, &["shift"]),
    (
        Mods::SUPER,
        &["super", "mod4", "win", "logo", "meta", "cmd"],
    ),
];

/// Named keys: canonical xkb keysym name and lowercase aliases. Letters and
/// digits are their lowercase character; `F1`..`F24` are handled separately.
pub const KEY_NAMES: &[(&str, &[&str])] = &[
    ("Return", &["return", "enter", "ret"]),
    ("KP_Enter", &["kp_enter"]),
    ("Escape", &["escape", "esc"]),
    ("Tab", &["tab"]),
    ("BackSpace", &["backspace", "bksp"]),
    ("Delete", &["delete", "del"]),
    ("KP_Delete", &["kp_delete", "kp_del"]),
    ("Insert", &["insert", "ins"]),
    ("Home", &["home"]),
    ("End", &["end"]),
    ("Prior", &["prior", "page_up", "pageup", "pgup"]),
    ("Next", &["next", "page_down", "pagedown", "pgdn"]),
    ("Left", &["left"]),
    ("Right", &["right"]),
    ("Up", &["up"]),
    ("Down", &["down"]),
    ("space", &["space", "spc"]),
    ("minus", &["minus", "-"]),
    ("equal", &["equal", "="]),
    ("plus", &["plus", "+"]),
    ("bracketleft", &["bracketleft", "["]),
    ("bracketright", &["bracketright", "]"]),
    ("backslash", &["backslash", "\\"]),
    ("semicolon", &["semicolon", ";"]),
    ("apostrophe", &["apostrophe", "'"]),
    ("comma", &["comma", ","]),
    ("period", &["period", "."]),
    ("slash", &["slash", "/"]),
    ("grave", &["grave", "`"]),
    ("Print", &["print", "printscreen", "prtsc"]),
    ("Menu", &["menu"]),
    ("Pause", &["pause"]),
    ("XF86AudioMute", &["xf86audiomute"]),
    ("XF86AudioRaiseVolume", &["xf86audioraisevolume"]),
    ("XF86AudioLowerVolume", &["xf86audiolowervolume"]),
    ("XF86AudioPlay", &["xf86audioplay"]),
    ("XF86AudioPause", &["xf86audiopause"]),
    ("XF86AudioNext", &["xf86audionext"]),
    ("XF86AudioPrev", &["xf86audioprev"]),
    ("XF86MonBrightnessUp", &["xf86monbrightnessup"]),
    ("XF86MonBrightnessDown", &["xf86monbrightnessdown"]),
];

/// Why a chord is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChordError {
    /// Empty chord or empty `+` segment.
    #[error("empty key or modifier")]
    Empty,
    /// A segment before the key is not a modifier.
    #[error("{0:?} is not a modifier (ctrl, alt, shift, super)")]
    NotAModifier(String),
    /// A modifier was given twice.
    #[error("modifier {0:?} given twice")]
    DuplicateModifier(String),
    /// The chord has only modifiers.
    #[error("needs a non-modifier key")]
    NoKey,
    /// Unknown key name.
    #[error("unknown key {0:?}")]
    UnknownKey(String),
}

/// A normalized key chord such as `ctrl+shift+w`.
///
/// Modifiers print in the fixed order ctrl, alt, shift, super; the key prints
/// as its canonical xkb keysym name. Letter case is ignored, so shift must be
/// explicit (`ctrl+W` is `ctrl+w`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chord {
    /// Modifiers.
    pub mods: Mods,
    /// Canonical key name.
    pub key: String,
}

fn modifier(name: &str) -> Option<Mods> {
    let lower = name.to_ascii_lowercase();
    MOD_ALIASES
        .iter()
        .find(|(_, a)| a.contains(&lower.as_str()))
        .map(|(m, _)| *m)
}

/// Canonical name of a key, or `None` when unknown.
pub fn canonical_key(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let mut chars = lower.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && c.is_ascii_alphanumeric()
    {
        return Some(c.to_string());
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|d| d.parse::<u8>().ok())
        && (1..=24).contains(&n)
        && !lower[1..].starts_with('0')
    {
        return Some(format!("F{n}"));
    }
    KEY_NAMES
        .iter()
        .find(|(canon, aliases)| {
            canon.eq_ignore_ascii_case(&lower) || aliases.contains(&lower.as_str())
        })
        .map(|(canon, _)| (*canon).to_owned())
}

impl Chord {
    /// Builds a chord from modifiers and a key name.
    pub fn new(mods: Mods, key: &str) -> Result<Self, ChordError> {
        if modifier(key).is_some() {
            return Err(ChordError::NoKey);
        }
        let key = canonical_key(key).ok_or_else(|| ChordError::UnknownKey(key.to_owned()))?;
        Ok(Self { mods, key })
    }

    /// Builds a chord from a Hyprland bind (`modmask` and key name).
    pub fn from_xkb(mask: u32, key: &str) -> Result<Self, ChordError> {
        Self::new(Mods::from_xkb_mask(mask), key)
    }

    /// True for unmodified activation keys (Return, KP_Enter, space).
    pub fn is_activation(&self) -> bool {
        self.mods.is_empty() && matches!(self.key.as_str(), "Return" | "KP_Enter" | "space")
    }
}

impl FromStr for Chord {
    type Err = ChordError;

    fn from_str(s: &str) -> Result<Self, ChordError> {
        let (mod_part, key) = if s == "+" {
            ("", "+")
        } else if let Some(m) = s.strip_suffix("++") {
            (m, "+")
        } else {
            s.rsplit_once('+').unwrap_or(("", s))
        };
        if key.is_empty() {
            return Err(ChordError::Empty);
        }
        let mut mods = Mods::NONE;
        if !mod_part.is_empty() {
            for piece in mod_part.split('+') {
                if piece.is_empty() {
                    return Err(ChordError::Empty);
                }
                let m =
                    modifier(piece).ok_or_else(|| ChordError::NotAModifier(piece.to_owned()))?;
                if mods.contains(m) {
                    return Err(ChordError::DuplicateModifier(piece.to_owned()));
                }
                mods = mods.with(m);
            }
        }
        Self::new(mods, key)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in Mods::ORDER {
            if self.mods.contains(m) {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

impl Serialize for Chord {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------- commands

/// `scroll` direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollDir {
    /// Towards the start.
    Up,
    /// Towards the end.
    Down,
}

/// Mouse button for `click`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Button {
    /// Primary.
    #[default]
    Left,
    /// Secondary.
    Right,
    /// Middle.
    Middle,
}

/// Destination of `window wN to …`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Destination {
    /// The agent workspace (`agent`). The daemon also treats a workspace
    /// that names the configured agent workspace (e.g. `name:gents`) as this.
    Agent,
    /// A Hyprland workspace, e.g. `3` or `name:mail`.
    Workspace(String),
}

/// What `wait` waits for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WaitFor {
    /// A fixed delay in milliseconds.
    Ms(u32),
    /// An element of the snapshot to appear / become showing.
    Element(ElementRef),
    /// The target window title to contain this text.
    Title(String),
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// `press #N`: default action.
    Press(ElementRef),
    /// `focus #N`: grab focus inside the app.
    Focus(ElementRef),
    /// `set #N "text"`: replace the text.
    Set {
        /// Target.
        element: ElementRef,
        /// New contents.
        text: String,
    },
    /// `insert #N "text"`: insert at the caret.
    Insert {
        /// Target.
        element: ElementRef,
        /// Text to insert.
        text: String,
    },
    /// `select #N`.
    Select(ElementRef),
    /// `check #N`: toggle.
    Check(ElementRef),
    /// `value #N 42`.
    Value {
        /// Target.
        element: ElementRef,
        /// Finite value with `|v| ≤ MAX_VALUE_ABS`.
        value: f64,
    },
    /// `scroll #N up|down [n]`.
    Scroll {
        /// Target.
        element: ElementRef,
        /// Direction.
        dir: ScrollDir,
        /// Repeat count, 1..=MAX_SCROLL.
        amount: u32,
    },
    /// `key <chord> [to wN]`.
    Key {
        /// Chord to send.
        chord: Chord,
        /// Explicit target window.
        to: Option<WindowRef>,
    },
    /// `type "text"` into the focused element (pilot).
    Type(String),
    /// `click @x,y [button] [double]`.
    Click {
        /// Image point.
        at: ImagePoint,
        /// Button.
        button: Button,
        /// Double click.
        double: bool,
    },
    /// `drag @x,y @x,y`.
    Drag {
        /// Start.
        from: ImagePoint,
        /// End.
        to: ImagePoint,
    },
    /// `move @x,y`.
    Move(ImagePoint),
    /// `wheel @x,y dy`.
    Wheel {
        /// Image point.
        at: ImagePoint,
        /// Non-zero notches; positive scrolls down.
        dy: i32,
    },
    /// `launch "app"`: `.desktop` id or name.
    Launch(String),
    /// `browse "folder"`: open a folder in the default file manager (an
    /// absolute path or one starting with `~`; the daemon canonicalises it).
    Browse(String),
    /// `window wN to agent|<workspace>`.
    WindowTo {
        /// Window to move.
        window: WindowRef,
        /// Destination.
        dest: Destination,
    },
    /// `show agent`.
    ShowAgent,
    /// `hide agent`.
    HideAgent,
    /// `close wN`.
    Close(WindowRef),
    /// `wait …`.
    Wait(WaitFor),
}

impl Command {
    /// Canonical verb.
    pub fn verb(&self) -> &'static str {
        match self {
            Self::Press(_) => "press",
            Self::Focus(_) => "focus",
            Self::Set { .. } => "set",
            Self::Insert { .. } => "insert",
            Self::Select(_) => "select",
            Self::Check(_) => "check",
            Self::Value { .. } => "value",
            Self::Scroll { .. } => "scroll",
            Self::Key { .. } => "key",
            Self::Type(_) => "type",
            Self::Click { .. } => "click",
            Self::Drag { .. } => "drag",
            Self::Move(_) => "move",
            Self::Wheel { .. } => "wheel",
            Self::Launch(_) => "launch",
            Self::Browse(_) => "browse",
            Self::WindowTo { .. } => "window",
            Self::ShowAgent => "show",
            Self::HideAgent => "hide",
            Self::Close(_) => "close",
            Self::Wait(_) => "wait",
        }
    }

    /// Element referenced by the command, if any.
    pub fn element(&self) -> Option<ElementRef> {
        match self {
            Self::Press(e) | Self::Focus(e) | Self::Select(e) | Self::Check(e) => Some(*e),
            Self::Set { element, .. }
            | Self::Insert { element, .. }
            | Self::Value { element, .. }
            | Self::Scroll { element, .. } => Some(*element),
            Self::Wait(WaitFor::Element(e)) => Some(*e),
            _ => None,
        }
    }

    /// Window referenced by the command, if any.
    pub fn window(&self) -> Option<WindowRef> {
        match self {
            Self::Key { to, .. } => *to,
            Self::WindowTo { window, .. } | Self::Close(window) => Some(*window),
            _ => None,
        }
    }

    /// Image points used by the command.
    pub fn points(&self) -> Vec<ImagePoint> {
        match self {
            Self::Click { at, .. } | Self::Move(at) | Self::Wheel { at, .. } => vec![*at],
            Self::Drag { from, to } => vec![*from, *to],
            _ => Vec::new(),
        }
    }

    /// True when the command needs a snapshot (`#N` or `@x,y`).
    pub fn needs_snapshot(&self) -> bool {
        self.element().is_some() || !self.points().is_empty()
    }

    /// Text that will be entered into the target (`type`, `set`, `insert`).
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Type(t) | Self::Set { text: t, .. } | Self::Insert { text: t, .. } => Some(t),
            _ => None,
        }
    }

    /// True for pointer commands (`click`, `drag`, `move`, `wheel`).
    pub fn is_pointer(&self) -> bool {
        matches!(
            self,
            Self::Click { .. } | Self::Drag { .. } | Self::Move(_) | Self::Wheel { .. }
        )
    }
}

/// Whether `mode` permits `cmd` (design §5 assist/pilot columns).
///
/// `dry_run` permits everything because nothing runs. `assist` refuses `type`,
/// `key` and pointer commands: on Wayland a key event needs real seat focus,
/// so keyboard input cannot stay in the background (M0 spike S2f). `window wN to <workspace>` in assist is only allowed
/// out of the agent workspace; that needs the window's workspace and is checked
/// by [`crate::policy::evaluate`]. Session lock and pending prompts are daemon
/// preconditions, not part of this table.
pub fn mode_allows(cmd: &Command, mode: Mode) -> bool {
    match mode {
        Mode::DryRun | Mode::Pilot => true,
        Mode::Assist => {
            !(cmd.is_pointer() || matches!(cmd, Command::Type(_) | Command::Key { .. }))
        }
    }
}

/// Quotes text with the grammar's escapes.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let v = self.verb();
        match self {
            Self::Press(e) | Self::Focus(e) | Self::Select(e) | Self::Check(e) => {
                write!(f, "{v} {e}")
            }
            Self::Set { element, text } | Self::Insert { element, text } => {
                write!(f, "{v} {element} {}", quote(text))
            }
            Self::Value { element, value } => write!(f, "value {element} {value}"),
            Self::Scroll {
                element,
                dir,
                amount,
            } => {
                let d = if *dir == ScrollDir::Up { "up" } else { "down" };
                write!(f, "scroll {element} {d} {amount}")
            }
            Self::Key { chord, to: None } => write!(f, "key {chord}"),
            Self::Key { chord, to: Some(w) } => write!(f, "key {chord} to {w}"),
            Self::Type(t) => write!(f, "type {}", quote(t)),
            Self::Click { at, button, double } => {
                write!(f, "click {at}")?;
                match button {
                    Button::Left => {}
                    Button::Right => f.write_str(" right")?,
                    Button::Middle => f.write_str(" middle")?,
                }
                if *double {
                    f.write_str(" double")?;
                }
                Ok(())
            }
            Self::Drag { from, to } => write!(f, "drag {from} {to}"),
            Self::Move(at) => write!(f, "move {at}"),
            Self::Wheel { at, dy } => write!(f, "wheel {at} {dy}"),
            Self::Launch(t) => write!(f, "launch {}", quote(t)),
            Self::Browse(p) => write!(f, "browse {}", quote(p)),
            Self::WindowTo {
                window,
                dest: Destination::Agent,
            } => write!(f, "window {window} to agent"),
            Self::WindowTo {
                window,
                dest: Destination::Workspace(ws),
            } => write!(f, "window {window} to {ws}"),
            Self::ShowAgent => f.write_str("show agent"),
            Self::HideAgent => f.write_str("hide agent"),
            Self::Close(w) => write!(f, "close {w}"),
            Self::Wait(WaitFor::Ms(ms)) => write!(f, "wait {ms}"),
            Self::Wait(WaitFor::Element(e)) => write!(f, "wait for {e}"),
            Self::Wait(WaitFor::Title(t)) => write!(f, "wait for title {}", quote(t)),
        }
    }
}

// ---------------------------------------------------------------- errors

/// Why a single line failed to parse.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    /// Blank line.
    #[error("command line is empty")]
    Empty,
    /// Line longer than [`MAX_LINE_CHARS`].
    #[error("line is longer than {MAX_LINE_CHARS} characters")]
    LineTooLong,
    /// Raw control character in the line.
    #[error("control characters are not allowed; use \\n, \\t or \\r inside quotes")]
    ControlChar,
    /// Missing closing quote.
    #[error("unterminated quoted string")]
    Unterminated,
    /// Unknown escape sequence.
    #[error("unknown escape \\{0} in quoted string (use \\\", \\\\, \\n, \\t, \\r)")]
    BadEscape(char),
    /// Text glued to a closing quote.
    #[error("a closing quote must be followed by a space or the end of the line")]
    TrailingAfterQuote,
    /// Quote inside a bare word.
    #[error("unexpected quote in {0:?}")]
    StrayQuote(String),
    /// Unknown verb.
    #[error("unknown command {0:?}; expected one of: {VERBS}")]
    UnknownVerb(String),
    /// Missing argument.
    #[error("`{verb}` needs {what}")]
    Missing {
        /// Verb.
        verb: &'static str,
        /// Expected argument.
        what: &'static str,
    },
    /// Extra or misplaced argument.
    #[error("`{verb}`: unexpected argument {got:?}")]
    Unexpected {
        /// Verb.
        verb: &'static str,
        /// Offending token.
        got: String,
    },
    /// Wrong argument form.
    #[error("`{verb}`: expected {what}, got {got:?}")]
    Invalid {
        /// Verb.
        verb: &'static str,
        /// Expected argument.
        what: &'static str,
        /// Offending token.
        got: String,
    },
    /// Number out of range.
    #[error("`{verb}`: {what} must be within {min}..={max}")]
    OutOfRange {
        /// Verb.
        verb: &'static str,
        /// Argument.
        what: &'static str,
        /// Lower bound.
        min: i64,
        /// Upper bound.
        max: i64,
    },
    /// Text argument too long.
    #[error("`{verb}`: {what} is longer than {max} characters")]
    TooLong {
        /// Verb.
        verb: &'static str,
        /// Argument.
        what: &'static str,
        /// Limit.
        max: usize,
    },
    /// Text argument must not be empty.
    #[error("`{verb}`: {what} must not be empty")]
    EmptyText {
        /// Verb.
        verb: &'static str,
        /// Argument.
        what: &'static str,
    },
    /// Invalid key chord.
    #[error("invalid key chord {chord:?}: {reason}")]
    Chord {
        /// The chord text.
        chord: String,
        /// Why.
        reason: ChordError,
    },
}

/// Why a batch of lines was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScriptError {
    /// No lines.
    #[error("act needs at least one command line")]
    NoLines,
    /// More than [`MAX_LINES`].
    #[error("too many lines: {got} (max {MAX_LINES})")]
    TooManyLines {
        /// Number given.
        got: usize,
    },
    /// A line failed to parse (1-based).
    #[error("line {line}: {error}")]
    Line {
        /// 1-based line number.
        line: usize,
        /// Cause.
        error: ParseError,
    },
    /// The `wait <ms>` lines exceed the act deadline.
    #[error("waits add up to {total_ms} ms, more than the {ACT_DEADLINE_MS} ms act deadline")]
    WaitBudget {
        /// Sum of waits.
        total_ms: u64,
    },
    /// A line needs a snapshot but none was given (1-based).
    #[error("line {line} uses #N or @x,y and needs `snapshot` from observe")]
    SnapshotRequired {
        /// 1-based line number.
        line: usize,
    },
}

// ---------------------------------------------------------------- parser

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Quoted(String),
}

fn tokenize(line: &str) -> Result<Vec<Tok>, ParseError> {
    if line.chars().any(|c| c.is_control() && c != '\t') {
        return Err(ParseError::ControlChar);
    }
    let mut toks = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut text = String::new();
            loop {
                match chars.next().ok_or(ParseError::Unterminated)? {
                    '"' => break,
                    '\\' => text.push(match chars.next().ok_or(ParseError::Unterminated)? {
                        '"' => '"',
                        '\\' => '\\',
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => return Err(ParseError::BadEscape(other)),
                    }),
                    other => text.push(other),
                }
            }
            if chars.peek().is_some_and(|c| !c.is_whitespace()) {
                return Err(ParseError::TrailingAfterQuote);
            }
            toks.push(Tok::Quoted(text));
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                word.push(c);
                chars.next();
            }
            if word.contains('"') {
                return Err(ParseError::StrayQuote(word));
            }
            toks.push(Tok::Word(word));
        }
    }
    Ok(toks)
}

struct Args {
    verb: &'static str,
    toks: std::vec::IntoIter<Tok>,
}

impl Args {
    fn next(&mut self, what: &'static str) -> Result<Tok, ParseError> {
        self.toks.next().ok_or(ParseError::Missing {
            verb: self.verb,
            what,
        })
    }

    fn word(&mut self, what: &'static str) -> Result<String, ParseError> {
        match self.next(what)? {
            Tok::Word(w) => Ok(w),
            Tok::Quoted(q) => Err(self.invalid(what, quote(&q))),
        }
    }

    fn opt_word(&mut self) -> Result<Option<String>, ParseError> {
        match self.toks.next() {
            None => Ok(None),
            Some(Tok::Word(w)) => Ok(Some(w)),
            Some(Tok::Quoted(q)) => Err(ParseError::Unexpected {
                verb: self.verb,
                got: quote(&q),
            }),
        }
    }

    fn keyword(&mut self, kw: &'static str) -> Result<(), ParseError> {
        let w = self.word(kw)?;
        if w.eq_ignore_ascii_case(kw) {
            Ok(())
        } else {
            Err(self.invalid(kw, w))
        }
    }

    fn quoted(
        &mut self,
        what: &'static str,
        max: usize,
        allow_empty: bool,
    ) -> Result<String, ParseError> {
        let text = match self.next(what)? {
            Tok::Quoted(q) => q,
            Tok::Word(w) => return Err(self.invalid(what, w)),
        };
        if !allow_empty && text.is_empty() {
            return Err(ParseError::EmptyText {
                verb: self.verb,
                what,
            });
        }
        if text.chars().count() > max {
            return Err(ParseError::TooLong {
                verb: self.verb,
                what,
                max,
            });
        }
        Ok(text)
    }

    fn element(&mut self) -> Result<ElementRef, ParseError> {
        let w = self.word("an element reference #N")?;
        w.parse()
            .map_err(|_| self.invalid("an element reference #N", w))
    }

    fn window(&mut self) -> Result<WindowRef, ParseError> {
        let w = self.word("a window reference wN")?;
        w.parse()
            .map_err(|_| self.invalid("a window reference wN", w))
    }

    fn point(&mut self) -> Result<ImagePoint, ParseError> {
        let w = self.word("an image point @x,y")?;
        w.parse()
            .map_err(|_| self.invalid("an image point @x,y", w))
    }

    fn int(&self, tok: String, what: &'static str, min: i64, max: i64) -> Result<i64, ParseError> {
        let digits = tok.strip_prefix('-').unwrap_or(&tok);
        if digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return Err(self.invalid(what, tok));
        }
        match tok.parse::<i64>() {
            Ok(v) if (min..=max).contains(&v) && tok != "-0" => Ok(v),
            _ => Err(ParseError::OutOfRange {
                verb: self.verb,
                what,
                min,
                max,
            }),
        }
    }

    fn finish(mut self) -> Result<(), ParseError> {
        match self.toks.next() {
            None => Ok(()),
            Some(Tok::Word(w)) => Err(ParseError::Unexpected {
                verb: self.verb,
                got: w,
            }),
            Some(Tok::Quoted(q)) => Err(ParseError::Unexpected {
                verb: self.verb,
                got: quote(&q),
            }),
        }
    }

    fn invalid(&self, what: &'static str, got: String) -> ParseError {
        ParseError::Invalid {
            verb: self.verb,
            what,
            got,
        }
    }
}

fn parse_number(a: &Args, tok: String) -> Result<f64, ParseError> {
    let body = tok.strip_prefix('-').unwrap_or(&tok);
    let (int, frac) = body.split_once('.').unwrap_or((body, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || !digits(frac) {
        return Err(a.invalid("a decimal number", tok));
    }
    match tok.parse::<f64>() {
        Ok(v) if v.is_finite() && v.abs() <= MAX_VALUE_ABS => Ok(v),
        _ => Err(ParseError::OutOfRange {
            verb: a.verb,
            what: "value",
            min: -(MAX_VALUE_ABS as i64),
            max: MAX_VALUE_ABS as i64,
        }),
    }
}

fn valid_workspace(ws: &str) -> bool {
    !ws.is_empty()
        && ws.chars().count() <= MAX_WORKSPACE_CHARS
        && !ws.starts_with('-')
        && ws
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ':' | '_' | '-' | '.' | '+'))
}

const VERB_NAMES: [&str; 21] = [
    "press", "focus", "set", "insert", "select", "check", "value", "scroll", "key", "type",
    "click", "drag", "move", "wheel", "launch", "browse", "window", "show", "hide", "close",
    "wait",
];

/// Parses one command line.
pub fn parse_line(line: &str) -> Result<Command, ParseError> {
    if line.chars().count() > MAX_LINE_CHARS {
        return Err(ParseError::LineTooLong);
    }
    let mut toks = tokenize(line)?.into_iter();
    let verb = match toks.next() {
        None => return Err(ParseError::Empty),
        Some(Tok::Quoted(q)) => return Err(ParseError::UnknownVerb(quote(&q))),
        Some(Tok::Word(w)) => {
            let lower = w.to_ascii_lowercase();
            *VERB_NAMES
                .iter()
                .find(|v| **v == lower)
                .ok_or(ParseError::UnknownVerb(w))?
        }
    };
    let mut a = Args { verb, toks };
    let cmd = match verb {
        "press" => Command::Press(a.element()?),
        "focus" => Command::Focus(a.element()?),
        "select" => Command::Select(a.element()?),
        "check" => Command::Check(a.element()?),
        "set" => Command::Set {
            element: a.element()?,
            text: a.quoted("quoted text", MAX_TEXT_CHARS, true)?,
        },
        "insert" => Command::Insert {
            element: a.element()?,
            text: a.quoted("quoted text", MAX_TEXT_CHARS, false)?,
        },
        "value" => {
            let element = a.element()?;
            let tok = a.word("a number")?;
            Command::Value {
                element,
                value: parse_number(&a, tok)?,
            }
        }
        "scroll" => {
            let element = a.element()?;
            let d = a.word("up or down")?;
            let dir = match d.to_ascii_lowercase().as_str() {
                "up" => ScrollDir::Up,
                "down" => ScrollDir::Down,
                _ => return Err(a.invalid("up or down", d)),
            };
            let amount = match a.opt_word()? {
                None => 1,
                Some(t) => a.int(t, "scroll count", 1, MAX_SCROLL.into())? as u32,
            };
            Command::Scroll {
                element,
                dir,
                amount,
            }
        }
        "key" => {
            let raw = a.word("a key chord")?;
            let chord = raw.parse().map_err(|reason| ParseError::Chord {
                chord: raw.clone(),
                reason,
            })?;
            let to = match a.opt_word()? {
                None => None,
                Some(t) if t.eq_ignore_ascii_case("to") => Some(a.window()?),
                Some(t) => return Err(ParseError::Unexpected { verb, got: t }),
            };
            Command::Key { chord, to }
        }
        "type" => Command::Type(a.quoted("quoted text", MAX_TEXT_CHARS, false)?),
        "click" => {
            let at = a.point()?;
            let (mut button, mut double) = (None, false);
            while let Some(t) = a.opt_word()? {
                match t.to_ascii_lowercase().as_str() {
                    "left" if button.is_none() => button = Some(Button::Left),
                    "right" if button.is_none() => button = Some(Button::Right),
                    "middle" if button.is_none() => button = Some(Button::Middle),
                    "double" if !double => double = true,
                    _ => return Err(ParseError::Unexpected { verb, got: t }),
                }
            }
            Command::Click {
                at,
                button: button.unwrap_or_default(),
                double,
            }
        }
        "drag" => Command::Drag {
            from: a.point()?,
            to: a.point()?,
        },
        "move" => Command::Move(a.point()?),
        "wheel" => {
            let at = a.point()?;
            let tok = a.word("a wheel delta")?;
            let dy = a.int(tok, "wheel delta", (-MAX_WHEEL).into(), MAX_WHEEL.into())? as i32;
            if dy == 0 {
                return Err(ParseError::OutOfRange {
                    verb,
                    what: "wheel delta (non-zero)",
                    min: (-MAX_WHEEL).into(),
                    max: MAX_WHEEL.into(),
                });
            }
            Command::Wheel { at, dy }
        }
        "launch" => {
            let target = a.quoted("a quoted app name or .desktop id", MAX_NAME_CHARS, false)?;
            if target.chars().any(char::is_control)
                || target.trim() != target
                || target.starts_with('-')
            {
                return Err(a.invalid(
                    "an app name without control characters, surrounding spaces or a leading '-'",
                    quote(&target),
                ));
            }
            Command::Launch(target)
        }
        "browse" => {
            let path = a.quoted(
                "a quoted folder path",
                crate::apps::file_manager::MAX_PATH_CHARS,
                false,
            )?;
            if !(path.starts_with('/') || path.starts_with('~')) {
                return Err(a.invalid(
                    "an absolute folder path or one starting with ~/",
                    quote(&path),
                ));
            }
            Command::Browse(path)
        }
        "window" => {
            let window = a.window()?;
            a.keyword("to")?;
            let ws = a.word("agent or a workspace name")?;
            let dest = if ws.eq_ignore_ascii_case("agent") {
                Destination::Agent
            } else if valid_workspace(&ws) {
                Destination::Workspace(ws)
            } else {
                return Err(a.invalid("agent or a workspace name", ws));
            };
            Command::WindowTo { window, dest }
        }
        "show" | "hide" => {
            a.keyword("agent")?;
            if verb == "show" {
                Command::ShowAgent
            } else {
                Command::HideAgent
            }
        }
        "close" => Command::Close(a.window()?),
        "wait" => {
            let first = a.word("milliseconds, `for #N` or `for title \"…\"`")?;
            if first.eq_ignore_ascii_case("for") {
                match a.next("#N or title")? {
                    Tok::Word(w) if w.eq_ignore_ascii_case("title") => Command::Wait(
                        WaitFor::Title(a.quoted("quoted title text", MAX_NAME_CHARS, false)?),
                    ),
                    Tok::Word(w) => Command::Wait(WaitFor::Element(
                        w.parse().map_err(|_| a.invalid("#N or title", w))?,
                    )),
                    Tok::Quoted(q) => return Err(a.invalid("#N or title", quote(&q))),
                }
            } else {
                Command::Wait(WaitFor::Ms(a.int(
                    first,
                    "wait milliseconds",
                    1,
                    MAX_WAIT_MS.into(),
                )? as u32))
            }
        }
        _ => unreachable!("verb comes from VERB_NAMES"),
    };
    a.finish()?;
    Ok(cmd)
}

/// Parses a batch of lines (1..=[`MAX_LINES`]) atomically: any bad line rejects
/// the batch, and the sum of `wait <ms>` must fit in [`ACT_DEADLINE_MS`].
pub fn parse_script<S: AsRef<str>>(lines: &[S]) -> Result<Vec<Command>, ScriptError> {
    if lines.is_empty() {
        return Err(ScriptError::NoLines);
    }
    if lines.len() > MAX_LINES {
        return Err(ScriptError::TooManyLines { got: lines.len() });
    }
    let cmds = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            parse_line(l.as_ref()).map_err(|error| ScriptError::Line { line: i + 1, error })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let total_ms: u64 = cmds
        .iter()
        .map(|c| match c {
            Command::Wait(WaitFor::Ms(ms)) => u64::from(*ms),
            _ => 0,
        })
        .sum();
    if total_ms > u64::from(ACT_DEADLINE_MS) {
        return Err(ScriptError::WaitBudget { total_ms });
    }
    Ok(cmds)
}

/// Proptest strategies shared by the crate's tests.
#[cfg(test)]
pub(crate) mod arb {
    use super::*;
    use proptest::prelude::*;

    fn el(n: u32) -> ElementRef {
        ElementRef::new(n).unwrap()
    }

    fn win(n: u32) -> WindowRef {
        WindowRef::new(n).unwrap()
    }

    fn pt(x: u32, y: u32) -> ImagePoint {
        ImagePoint { x, y }
    }

    pub(crate) fn arb_text(max: usize) -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                8 => prop::char::range(' ', '~'),
                1 => Just('\n'), 1 => Just('\t'), 1 => Just('"'), 1 => Just('\\'), 1 => Just('é'), 1 => Just('漢'),
            ],
            1..max,
        )
        .prop_map(|v| v.into_iter().collect())
    }

    pub(crate) fn arb_chord() -> impl Strategy<Value = Chord> {
        let keys: Vec<String> = ('a'..='z')
            .map(String::from)
            .chain(('0'..='9').map(String::from))
            .chain((1..=24).map(|n| format!("F{n}")))
            .chain(KEY_NAMES.iter().map(|(k, _)| (*k).to_owned()))
            .collect();
        (0u8..16, prop::sample::select(keys)).prop_map(|(m, k)| Chord {
            mods: Mods(m),
            key: k,
        })
    }

    pub(crate) fn arb_command() -> impl Strategy<Value = Command> {
        let e = (1u32..=ElementRef::MAX).prop_map(el);
        let w = (1u32..=WindowRef::MAX).prop_map(win);
        let p = (0u32..16_384, 0u32..16_384).prop_map(|(x, y)| pt(x, y));
        prop_oneof![
            e.clone().prop_map(Command::Press),
            e.clone().prop_map(Command::Focus),
            e.clone().prop_map(Command::Select),
            e.clone().prop_map(Command::Check),
            (e.clone(), prop_oneof![Just(String::new()), arb_text(64)])
                .prop_map(|(element, text)| Command::Set { element, text }),
            (e.clone(), arb_text(64)).prop_map(|(element, text)| Command::Insert { element, text }),
            (e.clone(), -1_000_000_000i64..1_000_000_000, 0u32..4).prop_map(|(element, v, d)| {
                Command::Value {
                    element,
                    value: v as f64 / 10f64.powi(d as i32),
                }
            }),
            (e.clone(), any::<bool>(), 1u32..=MAX_SCROLL).prop_map(|(element, up, amount)| {
                Command::Scroll {
                    element,
                    dir: if up { ScrollDir::Up } else { ScrollDir::Down },
                    amount,
                }
            }),
            (arb_chord(), prop::option::of(w.clone()))
                .prop_map(|(chord, to)| Command::Key { chord, to }),
            arb_text(64).prop_map(Command::Type),
            (
                p.clone(),
                prop::sample::select(vec![Button::Left, Button::Right, Button::Middle]),
                any::<bool>()
            )
                .prop_map(|(at, button, double)| Command::Click { at, button, double }),
            (p.clone(), p.clone()).prop_map(|(from, to)| Command::Drag { from, to }),
            p.clone().prop_map(Command::Move),
            (
                p,
                (-MAX_WHEEL..=MAX_WHEEL).prop_filter("non-zero", |d| *d != 0)
            )
                .prop_map(|(at, dy)| Command::Wheel { at, dy }),
            "[a-zA-Z0-9][a-zA-Z0-9 ._-]{0,40}[a-zA-Z0-9]".prop_map(Command::Launch),
            (prop::sample::select(vec!["/", "~", "~/"]), arb_text(40))
                .prop_map(|(head, tail)| Command::Browse(format!("{head}{tail}"))),
            (
                w.clone(),
                prop_oneof![
                    Just(Destination::Agent),
                    "[a-z0-9:_-]{1,20}"
                        .prop_filter("valid", |s| valid_workspace(s) && s != "agent")
                        .prop_map(Destination::Workspace)
                ]
            )
                .prop_map(|(window, dest)| Command::WindowTo { window, dest }),
            Just(Command::ShowAgent),
            Just(Command::HideAgent),
            w.prop_map(Command::Close),
            (1u32..=MAX_WAIT_MS).prop_map(|ms| Command::Wait(WaitFor::Ms(ms))),
            e.prop_map(|x| Command::Wait(WaitFor::Element(x))),
            arb_text(64).prop_map(|t| Command::Wait(WaitFor::Title(t))),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::arb::*;
    use super::*;
    use proptest::prelude::*;

    fn el(n: u32) -> ElementRef {
        ElementRef::new(n).unwrap()
    }

    fn win(n: u32) -> WindowRef {
        WindowRef::new(n).unwrap()
    }

    fn pt(x: u32, y: u32) -> ImagePoint {
        ImagePoint { x, y }
    }

    fn chord(s: &str) -> Chord {
        s.parse().unwrap()
    }

    #[test]
    fn parses_every_command() {
        let cases: Vec<(&str, Command)> = vec![
            ("press #7", Command::Press(el(7))),
            ("focus #1", Command::Focus(el(1))),
            ("select #2", Command::Select(el(2))),
            ("check #3", Command::Check(el(3))),
            (
                "set #4 \"Q3 report\"",
                Command::Set {
                    element: el(4),
                    text: "Q3 report".into(),
                },
            ),
            (
                "set #4 \"\"",
                Command::Set {
                    element: el(4),
                    text: String::new(),
                },
            ),
            (
                "insert #5 \"a\\nb\"",
                Command::Insert {
                    element: el(5),
                    text: "a\nb".into(),
                },
            ),
            (
                "value #6 42",
                Command::Value {
                    element: el(6),
                    value: 42.0,
                },
            ),
            (
                "value #6 -0.5",
                Command::Value {
                    element: el(6),
                    value: -0.5,
                },
            ),
            (
                "scroll #8 down",
                Command::Scroll {
                    element: el(8),
                    dir: ScrollDir::Down,
                    amount: 1,
                },
            ),
            (
                "scroll #8 up 3",
                Command::Scroll {
                    element: el(8),
                    dir: ScrollDir::Up,
                    amount: 3,
                },
            ),
            (
                "key ctrl+s",
                Command::Key {
                    chord: chord("ctrl+s"),
                    to: None,
                },
            ),
            (
                "key Super+Shift+Return to w2",
                Command::Key {
                    chord: chord("shift+super+Return"),
                    to: Some(win(2)),
                },
            ),
            (
                "type \"hello \\\"world\\\"\"",
                Command::Type("hello \"world\"".into()),
            ),
            (
                "click @10,20",
                Command::Click {
                    at: pt(10, 20),
                    button: Button::Left,
                    double: false,
                },
            ),
            (
                "click @10,20 right double",
                Command::Click {
                    at: pt(10, 20),
                    button: Button::Right,
                    double: true,
                },
            ),
            (
                "click @1,2 double middle",
                Command::Click {
                    at: pt(1, 2),
                    button: Button::Middle,
                    double: true,
                },
            ),
            (
                "drag @1,2 @3,4",
                Command::Drag {
                    from: pt(1, 2),
                    to: pt(3, 4),
                },
            ),
            ("move @5,6", Command::Move(pt(5, 6))),
            (
                "wheel @5,6 -3",
                Command::Wheel {
                    at: pt(5, 6),
                    dy: -3,
                },
            ),
            ("launch \"firefox\"", Command::Launch("firefox".into())),
            (
                "browse \"~/Videos/gents\"",
                Command::Browse("~/Videos/gents".into()),
            ),
            (
                "BROWSE \"/tmp/a \\\"b\\\"\\n$(x)\"",
                Command::Browse("/tmp/a \"b\"\n$(x)".into()),
            ),
            (
                "window w3 to agent",
                Command::WindowTo {
                    window: win(3),
                    dest: Destination::Agent,
                },
            ),
            (
                "window w3 to special:gents",
                Command::WindowTo {
                    window: win(3),
                    dest: Destination::Workspace("special:gents".into()),
                },
            ),
            (
                "window w3 to 2",
                Command::WindowTo {
                    window: win(3),
                    dest: Destination::Workspace("2".into()),
                },
            ),
            (
                "window w3 to name:mail",
                Command::WindowTo {
                    window: win(3),
                    dest: Destination::Workspace("name:mail".into()),
                },
            ),
            ("show agent", Command::ShowAgent),
            ("HIDE Agent", Command::HideAgent),
            ("close w9", Command::Close(win(9))),
            ("wait 250", Command::Wait(WaitFor::Ms(250))),
            ("wait for #3", Command::Wait(WaitFor::Element(el(3)))),
            (
                "wait for title \"Inbox\"",
                Command::Wait(WaitFor::Title("Inbox".into())),
            ),
            ("  Press   #7  ", Command::Press(el(7))),
        ];
        for (line, want) in cases {
            assert_eq!(parse_line(line).unwrap(), want, "{line}");
        }
    }

    #[test]
    fn display_is_canonical() {
        let cases = [
            ("PRESS #7", "press #7"),
            ("scroll #8 DOWN", "scroll #8 down 1"),
            ("key Control+ALT+delete", "key ctrl+alt+Delete"),
            ("key shift+ctrl+W", "key ctrl+shift+w"),
            ("click @1,2 left", "click @1,2"),
            ("click @1,2 double right", "click @1,2 right double"),
            ("window w1 to AGENT", "window w1 to agent"),
            ("insert #1 \"tab\\there\"", "insert #1 \"tab\\there\""),
            ("value #1 1.50", "value #1 1.5"),
        ];
        for (input, want) in cases {
            assert_eq!(parse_line(input).unwrap().to_string(), want);
        }
    }

    #[test]
    fn chords_normalize() {
        let cases = [
            ("ctrl+a", "ctrl+a"),
            ("Control+Shift+t", "ctrl+shift+t"),
            ("mod4+enter", "super+Return"),
            ("meta+l", "super+l"),
            ("alt+F4", "alt+F4"),
            ("alt+f4", "alt+F4"),
            ("ctrl++", "ctrl+plus"),
            ("+", "plus"),
            ("ctrl+-", "ctrl+minus"),
            ("ctrl+/", "ctrl+slash"),
            ("esc", "Escape"),
            ("pgdn", "Next"),
            ("XF86AudioMute", "XF86AudioMute"),
            ("shift+Tab", "shift+Tab"),
            ("BackSpace", "BackSpace"),
        ];
        for (input, want) in cases {
            assert_eq!(chord(input).to_string(), want, "{input}");
        }
        assert_eq!(chord("ctrl+shift+w"), chord("shift+ctrl+W"));
        assert_eq!(Chord::from_xkb(64 | 8, "G").unwrap(), chord("super+alt+g"));
        assert_eq!(
            Chord::from_xkb(64 | 2, "Q").unwrap(),
            chord("super+q"),
            "caps lock is ignored"
        );
        assert!(chord("Return").is_activation() && !chord("ctrl+Return").is_activation());
    }

    #[test]
    fn chord_errors() {
        let cases = [
            ("", ChordError::Empty),
            ("ctrl+", ChordError::Empty),
            ("ctrl++a", ChordError::Empty),
            ("ctrl+shift", ChordError::NoKey),
            ("a+b", ChordError::NotAModifier("a".into())),
            (
                "ctrl+control+a",
                ChordError::DuplicateModifier("control".into()),
            ),
            ("ctrl+F25", ChordError::UnknownKey("F25".into())),
            ("ctrl+F01", ChordError::UnknownKey("F01".into())),
            ("ctrl+hyper", ChordError::UnknownKey("hyper".into())),
            ("ctrl+é", ChordError::UnknownKey("é".into())),
        ];
        for (input, want) in cases {
            assert_eq!(input.parse::<Chord>().unwrap_err(), want, "{input:?}");
        }
    }

    type ErrCheck = fn(&ParseError) -> bool;

    #[test]
    fn rejects_bad_lines() {
        use ParseError as E;
        let cases: Vec<(String, ErrCheck)> = vec![
            ("".into(), |e| *e == E::Empty),
            ("   ".into(), |e| *e == E::Empty),
            ("frobnicate #1".into(), |e| matches!(e, E::UnknownVerb(_))),
            ("\"press\" #1".into(), |e| matches!(e, E::UnknownVerb(_))),
            ("press".into(), |e| {
                matches!(e, E::Missing { verb: "press", .. })
            }),
            ("press 7".into(), |e| matches!(e, E::Invalid { .. })),
            ("press #0".into(), |e| matches!(e, E::Invalid { .. })),
            ("press #1 #2".into(), |e| matches!(e, E::Unexpected { .. })),
            ("set #1 hello".into(), |e| matches!(e, E::Invalid { .. })),
            ("set #1 \"abc".into(), |e| *e == E::Unterminated),
            ("set #1 \"a\\qb\"".into(), |e| *e == E::BadEscape('q')),
            ("set #1 \"a\"b".into(), |e| *e == E::TrailingAfterQuote),
            ("set #1 a\"b\"".into(), |e| matches!(e, E::StrayQuote(_))),
            ("type \"a\u{1b}[31m\"".into(), |e| *e == E::ControlChar),
            ("type \"a\nb\"".into(), |e| *e == E::ControlChar),
            ("type \"\"".into(), |e| matches!(e, E::EmptyText { .. })),
            (
                format!("type \"{}\"", "x".repeat(MAX_TEXT_CHARS + 1)),
                |e| matches!(e, E::TooLong { .. }),
            ),
            (format!("type \"{}\"", "x".repeat(MAX_LINE_CHARS)), |e| {
                *e == E::LineTooLong
            }),
            ("value #1 nan".into(), |e| matches!(e, E::Invalid { .. })),
            ("value #1 1e5".into(), |e| matches!(e, E::Invalid { .. })),
            ("value #1 1.".into(), |e| matches!(e, E::Invalid { .. })),
            ("value #1 10000000000000".into(), |e| {
                matches!(e, E::OutOfRange { .. })
            }),
            ("scroll #1 sideways".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("scroll #1 up 0".into(), |e| {
                matches!(e, E::OutOfRange { .. })
            }),
            ("scroll #1 up 51".into(), |e| {
                matches!(e, E::OutOfRange { .. })
            }),
            ("scroll #1 up 03".into(), |e| matches!(e, E::Invalid { .. })),
            ("key ctrl+shift".into(), |e| {
                matches!(
                    e,
                    E::Chord {
                        reason: ChordError::NoKey,
                        ..
                    }
                )
            }),
            ("key ctrl+s w2".into(), |e| {
                matches!(e, E::Unexpected { .. })
            }),
            ("key ctrl+s to 2".into(), |e| matches!(e, E::Invalid { .. })),
            ("click 10 20".into(), |e| matches!(e, E::Invalid { .. })),
            ("click @1,2 left right".into(), |e| {
                matches!(e, E::Unexpected { .. })
            }),
            ("click @1,2 double double".into(), |e| {
                matches!(e, E::Unexpected { .. })
            }),
            ("drag @1,2".into(), |e| matches!(e, E::Missing { .. })),
            ("wheel @1,2 0".into(), |e| matches!(e, E::OutOfRange { .. })),
            ("wheel @1,2 -0".into(), |e| {
                matches!(e, E::OutOfRange { .. })
            }),
            ("wheel @1,2 99".into(), |e| {
                matches!(e, E::OutOfRange { .. })
            }),
            ("launch firefox".into(), |e| matches!(e, E::Invalid { .. })),
            ("launch \"--help\"".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("launch \" firefox\"".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("launch \"a\\nb\"".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("browse Videos".into(), |e| matches!(e, E::Invalid { .. })),
            ("browse \"Videos\"".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("browse \"\"".into(), |e| matches!(e, E::EmptyText { .. })),
            ("browse \"/a\" \"/b\"".into(), |e| {
                matches!(e, E::Unexpected { .. })
            }),
            (format!("browse \"/{}\"", "x".repeat(1024)), |e| {
                matches!(e, E::TooLong { .. })
            }),
            ("window w1 agent".into(), |e| matches!(e, E::Invalid { .. })),
            ("window w1 to -rf".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("window w1 to a/b".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("show desktop".into(), |e| matches!(e, E::Invalid { .. })),
            ("close #1".into(), |e| matches!(e, E::Invalid { .. })),
            ("wait 0".into(), |e| matches!(e, E::OutOfRange { .. })),
            ("wait 30001".into(), |e| matches!(e, E::OutOfRange { .. })),
            ("wait -5".into(), |e| matches!(e, E::OutOfRange { .. })),
            ("wait for".into(), |e| matches!(e, E::Missing { .. })),
            ("wait for title Inbox".into(), |e| {
                matches!(e, E::Invalid { .. })
            }),
            ("wait for w1".into(), |e| matches!(e, E::Invalid { .. })),
        ];
        for (line, check) in cases {
            let err = parse_line(&line).unwrap_err();
            assert!(check(&err), "{line:?} gave {err:?}");
            assert!(!err.to_string().is_empty());
        }
    }

    #[test]
    fn script_limits() {
        assert_eq!(parse_script::<&str>(&[]).unwrap_err(), ScriptError::NoLines);
        let many = vec!["wait 1"; MAX_LINES + 1];
        assert_eq!(
            parse_script(&many).unwrap_err(),
            ScriptError::TooManyLines { got: MAX_LINES + 1 }
        );
        assert_eq!(
            parse_script(&vec!["wait 1"; MAX_LINES]).unwrap().len(),
            MAX_LINES
        );
        assert_eq!(
            parse_script(&["wait 30000", "wait 30000"]).unwrap().len(),
            2
        );
        assert_eq!(
            parse_script(&["wait 30000", "wait 30000", "wait 1"]).unwrap_err(),
            ScriptError::WaitBudget { total_ms: 60_001 }
        );
        let err = parse_script(&["press #1", "bogus"]).unwrap_err();
        assert!(matches!(
            err,
            ScriptError::Line {
                line: 2,
                error: ParseError::UnknownVerb(_)
            }
        ));
        assert_eq!(
            err.to_string(),
            format!("line 2: unknown command \"bogus\"; expected one of: {VERBS}")
        );
    }

    #[test]
    fn mode_table() {
        let assist_ok = [
            "press #1",
            "focus #1",
            "set #1 \"x\"",
            "insert #1 \"x\"",
            "select #1",
            "check #1",
            "value #1 2",
            "scroll #1 up",
            "launch \"x\"",
            "browse \"~/Videos\"",
            "window w1 to agent",
            "window w1 to 3",
            "show agent",
            "hide agent",
            "close w1",
            "wait 5",
            "wait for #1",
            "wait for title \"x\"",
        ];
        let pilot_only = [
            "type \"x\"",
            "key ctrl+t",
            "key ctrl+t to w2",
            "click @1,1",
            "drag @1,1 @2,2",
            "move @1,1",
            "wheel @1,1 2",
        ];
        for l in assist_ok {
            let c = parse_line(l).unwrap();
            assert!(
                mode_allows(&c, Mode::Assist)
                    && mode_allows(&c, Mode::Pilot)
                    && mode_allows(&c, Mode::DryRun),
                "{l}"
            );
        }
        for l in pilot_only {
            let c = parse_line(l).unwrap();
            assert!(
                !mode_allows(&c, Mode::Assist)
                    && mode_allows(&c, Mode::Pilot)
                    && mode_allows(&c, Mode::DryRun),
                "{l}"
            );
        }
    }

    #[test]
    fn accessors() {
        let c = parse_line("drag @1,2 @3,4").unwrap();
        assert_eq!(c.points().len(), 2);
        assert!(c.needs_snapshot() && c.is_pointer() && c.element().is_none());
        let c = parse_line("key ctrl+w to w4").unwrap();
        assert_eq!(c.window(), Some(win(4)));
        assert!(!c.needs_snapshot());
        assert_eq!(parse_line("wait for #2").unwrap().element(), Some(el(2)));
        assert_eq!(parse_line("set #2 \"x\"").unwrap().text(), Some("x"));
        assert!(parse_line("launch \"x\"").unwrap().text().is_none());
        let b = parse_line("browse \"~/x\"").unwrap();
        assert!(b.text().is_none() && !b.needs_snapshot() && b.window().is_none());
        assert_eq!(b.verb(), "browse");
        assert_eq!(b.to_string(), "browse \"~/x\"");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn display_parse_round_trip(cmd in arb_command()) {
            let text = cmd.to_string();
            let back = parse_line(&text).map_err(|e| TestCaseError::fail(format!("{text:?}: {e}")))?;
            prop_assert_eq!(&back, &cmd);
            prop_assert_eq!(back.to_string(), text);
        }

        #[test]
        fn never_panics_on_arbitrary_input(s in "\\PC{0,200}") {
            let _ = parse_line(&s);
        }

        #[test]
        fn never_panics_on_grammar_like_input(
            words in prop::collection::vec(prop_oneof![
                Just("press".to_owned()), Just("key".to_owned()), Just("wait".to_owned()), Just("for".to_owned()),
                Just("to".to_owned()), Just("click".to_owned()), Just("window".to_owned()), Just("\"".to_owned()),
                "#[0-9]{0,7}", "w[0-9]{0,6}", "@[0-9,-]{0,8}", "[a-z+]{0,12}", "-?[0-9.]{0,14}", "\"[^\"]{0,8}\"?",
            ], 0..6)
        ) {
            let line = words.join(" ");
            if let Ok(cmd) = parse_line(&line) {
                // Whatever parses must re-parse identically from its canonical form.
                prop_assert_eq!(parse_line(&cmd.to_string()).unwrap(), cmd);
            }
        }

        #[test]
        fn parsed_commands_respect_limits(cmd in arb_command()) {
            let line = cmd.to_string();
            prop_assert!(line.chars().count() <= MAX_LINE_CHARS);
            if let Some(t) = cmd.text() { prop_assert!(t.chars().count() <= MAX_TEXT_CHARS); }
        }

        #[test]
        fn chord_round_trip(c in arb_chord()) {
            prop_assert_eq!(c.to_string().parse::<Chord>().unwrap(), c);
        }
    }
}
