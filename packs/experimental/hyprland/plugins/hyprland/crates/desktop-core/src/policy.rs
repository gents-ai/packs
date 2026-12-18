//! Deterministic safety policy (design §6, steps 3–5) plus the mode table.
//!
//! [`evaluate`] is the single entry point: it collects every applicable
//! finding ([`findings`]) and returns the most severe one, so adding
//! information can only escalate a verdict and a hard deny is never
//! downgraded. Every list is plain data below so it can be reviewed at a
//! glance. Matching is ASCII/Unicode-lowercase and word based; no regex.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::grammar::{Chord, Command, Destination, mode_allows};
use crate::protocol::Mode;

// ---------------------------------------------------------------- data

/// Window classes (lowercase substrings) that are never observed or acted on:
/// password managers, polkit agents, pinentry and keyrings.
pub const DENIED_CLASS_STEMS: &[&str] = &[
    "keepass",
    "bitwarden",
    "1password",
    "enpass",
    "lastpass",
    "dashlane",
    "nordpass",
    "protonpass",
    "proton pass",
    "passwordsafe",
    "org.gnome.world.secrets",
    "polkit",
    "pinentry",
    "gcr-prompter",
    "keyring",
    "kwallet",
    "ksecretd",
    "seahorse",
    "askpass",
];

/// Window classes of the daemon's own confirmation prompt.
pub const OWN_PROMPT_CLASSES: &[&str] = &["gents-desktop-prompt", "gents-desktopd"];

/// AT-SPI roles of password fields (normalized: lowercase, `-`/`_` → space).
pub const PASSWORD_ROLES: &[&str] = &["password text"];

/// Label substrings that mark a field as sensitive.
pub const SENSITIVE_SUBSTRINGS: &[&str] = &["password", "passphrase", "passcode"];

/// Label words (whole word, optional plural `s`) that mark a field as sensitive.
pub const SENSITIVE_WORDS: &[&str] = &["pin", "otp", "secret", "cvv", "cvc"];

/// Label word sequences that mark a field as sensitive.
pub const SENSITIVE_PHRASES: &[&[&str]] = &[&["card", "number"]];

/// Commands whose appearance in typed or launched text is a hard deny.
pub const PRIVILEGE_COMMANDS: &[&str] = &["sudo", "doas", "pkexec", "run0"];

/// Downloaders for the `curl … | sh` rule.
pub const DOWNLOADERS: &[&str] = &["curl", "wget"];

/// Shells for the `curl … | sh` rule.
pub const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];

/// Command-name prefixes that format or wipe filesystems.
pub const FORMAT_COMMAND_PREFIXES: &[&str] = &["mkfs", "wipefs"];

/// `rm -rf` targets that are a hard deny (after trimming trailing `/`).
pub const RM_ROOTISH_TARGETS: &[&str] = &[
    "/",
    "/*",
    "~",
    "~/*",
    "$home",
    "${home}",
    "$home/*",
    "${home}/*",
    "*",
    ".",
    "..",
    "/home",
    "/root",
    "/etc",
    "/usr",
    "/var",
    "/boot",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/opt",
    "/srv",
    "/dev",
    "/sys",
    "/proc",
];

/// Chords refused even when the compositor does not bind them (session escape hatches).
pub const RESERVED_CHORDS: &[&str] = &[
    "ctrl+alt+Delete",
    "ctrl+alt+BackSpace",
    "ctrl+alt+F1",
    "ctrl+alt+F2",
    "ctrl+alt+F3",
    "ctrl+alt+F4",
    "ctrl+alt+F5",
    "ctrl+alt+F6",
    "ctrl+alt+F7",
    "ctrl+alt+F8",
    "ctrl+alt+F9",
    "ctrl+alt+F10",
    "ctrl+alt+F11",
    "ctrl+alt+F12",
];

/// Chords that close tabs, windows or apps and need confirmation.
pub const CONFIRM_CHORDS: &[&str] = &["ctrl+w", "ctrl+q", "ctrl+shift+w", "alt+F4"];

/// Name stems (word prefixes) that make press/activate need confirmation.
pub const DESTRUCTIVE_STEMS: &[&str] = &[
    "delete",
    "remove",
    "send",
    "submit",
    "pay",
    "buy",
    "purchase",
    "publish",
    "post",
    "transfer",
    "erase",
    "format",
    "uninstall",
    "discard",
    "sign",
    "confirm",
];

/// A name whose first word is one of these is a back-out and never needs confirmation.
pub const BACK_OUT_WORDS: &[&str] = &["cancel", "close", "dismiss", "back"];

/// Word sequences that start with a destructive stem but are not destructive.
pub const NON_DESTRUCTIVE_PHRASES: &[&[&str]] = &[
    &["sign", "in"],
    &["sign", "up"],
    &["sign", "out"],
    &["signin"],
    &["signup"],
    &["signout"],
];

/// Terminal window classes (last `.`-segment, lowercase); any class containing
/// `terminal` also counts.
pub const TERMINAL_CLASSES: &[&str] = &[
    "alacritty",
    "kitty",
    "foot",
    "footclient",
    "wezterm",
    "wezterm-gui",
    "ghostty",
    "konsole",
    "kgx",
    "console",
    "ptyxis",
    "xterm",
    "uxterm",
    "urxvt",
    "rxvt",
    "st",
    "st-256color",
    "terminator",
    "tilix",
    "terminology",
    "rio",
    "contour",
    "blackbox",
];

// ---------------------------------------------------------------- verdicts

/// Stable reason codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Deny: the mode does not permit the command (§3/§5 table).
    ModeNotAllowed,
    /// Deny: assist may only move windows to or from the agent workspace.
    AgentWorkspaceOnly,
    /// Hard deny: the target is the daemon's own prompt.
    OwnPrompt,
    /// Hard deny: the window class is deny-listed.
    DeniedWindowClass,
    /// Hard deny: password role or sensitive label.
    PasswordField,
    /// Hard deny: the chord is a compositor bind (including the stop bind).
    CompositorBind,
    /// Hard deny: the chord is a reserved session chord (VT switch, ctrl+alt+Delete).
    ReservedChord,
    /// Hard deny: typed or launched text matches a dangerous shell pattern.
    DangerousText,
    /// Confirm: `close wN`.
    CloseWindow,
    /// Confirm: a chord that closes tabs, windows or apps.
    ConfirmChord,
    /// Confirm: press/activate on a target with a destructive name.
    DestructiveAction,
    /// Confirm: multi-line text into a terminal.
    MultilineTerminalText,
    /// Confirm: launch of something that is not a `.desktop` entry.
    NonDesktopLaunch,
    /// Confirm: recording a window outside the agent workspace, or a whole output.
    RecordOutsideAgentWorkspace,
    /// Confirm: saving a screenshot of a window outside the agent workspace,
    /// or of a whole output.
    ScreenshotOutsideAgentWorkspace,
}

impl Reason {
    /// Stable snake_case code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::ModeNotAllowed => "mode_not_allowed",
            Self::AgentWorkspaceOnly => "agent_workspace_only",
            Self::OwnPrompt => "own_prompt",
            Self::DeniedWindowClass => "denied_window_class",
            Self::PasswordField => "password_field",
            Self::CompositorBind => "compositor_bind",
            Self::ReservedChord => "reserved_chord",
            Self::DangerousText => "dangerous_text",
            Self::CloseWindow => "close_window",
            Self::ConfirmChord => "confirm_chord",
            Self::DestructiveAction => "destructive_action",
            Self::MultilineTerminalText => "multiline_terminal_text",
            Self::NonDesktopLaunch => "non_desktop_launch",
            Self::RecordOutsideAgentWorkspace => "record_outside_agent_workspace",
            Self::ScreenshotOutsideAgentWorkspace => "screenshot_outside_agent_workspace",
        }
    }

    /// True for the §6 hard-deny reasons, which no mode, context or operator
    /// approval can lift. Mode denials are denials too, but depend on the mode.
    pub const fn is_hard_deny(self) -> bool {
        matches!(
            self,
            Self::OwnPrompt
                | Self::DeniedWindowClass
                | Self::PasswordField
                | Self::CompositorBind
                | Self::ReservedChord
                | Self::DangerousText
        )
    }

    /// True for reasons that ask the operator.
    pub const fn is_confirm(self) -> bool {
        matches!(
            self,
            Self::CloseWindow
                | Self::ConfirmChord
                | Self::DestructiveAction
                | Self::MultilineTerminalText
                | Self::NonDesktopLaunch
                | Self::RecordOutsideAgentWorkspace
                | Self::ScreenshotOutsideAgentWorkspace
        )
    }

    /// Human-readable explanation.
    pub const fn message(self) -> &'static str {
        match self {
            Self::ModeNotAllowed => "not allowed in this mode",
            Self::AgentWorkspaceOnly => "assist only moves windows to or from the agent workspace",
            Self::OwnPrompt => "refusing to act on the confirmation prompt",
            Self::DeniedWindowClass => {
                "password managers, polkit, pinentry and keyring windows are off limits"
            }
            Self::PasswordField => "password and secret fields are off limits",
            Self::CompositorBind => "the chord is a compositor keybinding",
            Self::ReservedChord => "the chord is a reserved session chord",
            Self::DangerousText => "the text matches a dangerous command pattern",
            Self::CloseWindow => "closing a window needs confirmation",
            Self::ConfirmChord => "this chord closes a tab, window or app and needs confirmation",
            Self::DestructiveAction => "the target looks destructive and needs confirmation",
            Self::MultilineTerminalText => "multi-line text into a terminal needs confirmation",
            Self::NonDesktopLaunch => {
                "launching something that is not a .desktop entry needs confirmation"
            }
            Self::RecordOutsideAgentWorkspace => {
                "recording a window outside the agent workspace, or a whole screen, needs confirmation"
            }
            Self::ScreenshotOutsideAgentWorkspace => {
                "saving a screenshot of a window outside the agent workspace, or of a whole screen, needs confirmation"
            }
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

/// Policy outcome, ordered by severity `Allow < Confirm < Deny`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    /// Run it.
    Allow,
    /// Ask the operator first.
    Confirm {
        /// Why.
        reason: Reason,
    },
    /// Never run it.
    Deny {
        /// Why.
        reason: Reason,
    },
}

impl Verdict {
    /// 0 = allow, 1 = confirm, 2 = deny.
    pub const fn severity(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Confirm { .. } => 1,
            Self::Deny { .. } => 2,
        }
    }

    /// The more severe verdict; `self` wins ties so the first finding is reported.
    pub const fn max(self, other: Verdict) -> Verdict {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }

    /// The reason, if not `Allow`.
    pub const fn reason(self) -> Option<Reason> {
        match self {
            Self::Allow => None,
            Self::Confirm { reason } | Self::Deny { reason } => Some(reason),
        }
    }

    /// Outcome after the operator chose Allow in the prompt: `Confirm` becomes
    /// `Allow`; `Deny` stays `Deny`.
    pub const fn after_approval(self) -> Verdict {
        match self {
            Self::Confirm { .. } => Self::Allow,
            other => other,
        }
    }
}

// ---------------------------------------------------------------- context

/// Metadata of the target window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowMeta<'a> {
    /// Class / app id.
    pub class: &'a str,
    /// Title.
    pub title: &'a str,
    /// Workspace name.
    pub workspace: &'a str,
}

/// Metadata of the target element (or the focused element for `key`/`type`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ElementMeta<'a> {
    /// AT-SPI role.
    pub role: &'a str,
    /// Accessible name.
    pub name: &'a str,
}

/// Everything the policy may look at besides the command.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context<'a> {
    /// Requested mode.
    pub mode: Mode,
    /// Target window, when known.
    pub window: Option<WindowMeta<'a>>,
    /// Target element, when known.
    pub element: Option<ElementMeta<'a>>,
    /// Current compositor binds (including the stop bind).
    pub compositor_binds: &'a [Chord],
    /// True when a `launch` target resolved to an installed `.desktop` entry.
    pub desktop_entry: bool,
    /// The agent workspace as `j/clients` names it (e.g. `gents`); empty
    /// means unknown, so no window counts as being on it.
    pub agent_workspace: &'a str,
}

// ---------------------------------------------------------------- evaluation

/// Every applicable finding, hard denies first, in a fixed order.
pub fn findings(cmd: &Command, ctx: &Context<'_>) -> Vec<Verdict> {
    let mut out = Vec::new();
    let mut deny = |reason| out.push(Verdict::Deny { reason });

    if !mode_allows(cmd, ctx.mode) {
        deny(Reason::ModeNotAllowed);
    }
    if ctx.mode == Mode::Assist
        && matches!(
            cmd,
            Command::WindowTo {
                dest: Destination::Workspace(_),
                ..
            }
        )
        && ctx
            .window
            .is_none_or(|w| ctx.agent_workspace.is_empty() || w.workspace != ctx.agent_workspace)
    {
        deny(Reason::AgentWorkspaceOnly);
    }
    if !matches!(cmd, Command::Wait(_)) {
        if let Some(w) = ctx.window {
            if is_own_prompt(w.class) {
                deny(Reason::OwnPrompt);
            }
            if is_denied_class(w.class) {
                deny(Reason::DeniedWindowClass);
            }
        }
        if ctx
            .element
            .is_some_and(|e| is_sensitive_element(e.role, e.name))
        {
            deny(Reason::PasswordField);
        }
    }
    if let Command::Key { chord, .. } = cmd {
        if ctx.compositor_binds.contains(chord) {
            deny(Reason::CompositorBind);
        }
        if chord_in(chord, RESERVED_CHORDS) {
            deny(Reason::ReservedChord);
        }
    }
    let entered = match cmd {
        Command::Launch(t) => Some(t.as_str()),
        _ => cmd.text(),
    };
    if entered.is_some_and(|t| text_hazard(t).is_some()) {
        deny(Reason::DangerousText);
    }

    let mut confirm = |reason| out.push(Verdict::Confirm { reason });
    if matches!(cmd, Command::Close(_)) {
        confirm(Reason::CloseWindow);
    }
    if let Command::Key { chord, .. } = cmd
        && chord_in(chord, CONFIRM_CHORDS)
    {
        confirm(Reason::ConfirmChord);
    }
    let activates = match cmd {
        Command::Press(_) | Command::Check(_) | Command::Click { .. } => true,
        Command::Key { chord, .. } => chord.is_activation(),
        _ => false,
    };
    if activates && ctx.element.is_some_and(|e| is_destructive_name(e.name)) {
        confirm(Reason::DestructiveAction);
    }
    if cmd.text().is_some_and(|t| t.contains(['\n', '\r']))
        && ctx.window.is_some_and(|w| is_terminal_class(w.class))
    {
        confirm(Reason::MultilineTerminalText);
    }
    if matches!(cmd, Command::Launch(_)) && !ctx.desktop_entry {
        confirm(Reason::NonDesktopLaunch);
    }
    out
}

/// What is being saved: a video or a still image (same rules, own reason).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureKind {
    /// A screen recording.
    Recording,
    /// A saved screenshot.
    Screenshot,
}

impl CaptureKind {
    /// The reason a capture outside the agent workspace asks with.
    pub const fn outside_reason(self) -> Reason {
        match self {
            Self::Recording => Reason::RecordOutsideAgentWorkspace,
            Self::Screenshot => Reason::ScreenshotOutsideAgentWorkspace,
        }
    }
}

/// What a screen recording or saved screenshot would capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordSubject<'a> {
    /// One window.
    Window(WindowMeta<'a>),
    /// A whole output (monitor).
    Output {
        /// A deny-listed window (password manager, …) is visible on it now.
        denied_window_visible: bool,
    },
}

/// The verdict for starting a screen recording. A deny-listed window (or the
/// daemon's own prompt) is never recorded, and neither is an output showing
/// one; a window on the agent workspace (`agent_workspace` as `j/clients`
/// names it; empty: unknown) records without asking; any other window and
/// every output ask the operator first. The lock state is the caller's
/// (recording is refused while locked).
pub fn record_verdict(subject: RecordSubject<'_>, agent_workspace: &str) -> Verdict {
    capture_verdict(CaptureKind::Recording, subject, agent_workspace)
}

/// [`record_verdict`]'s rules for either kind of capture; only the confirm
/// reason differs (`screenshot_outside_agent_workspace` for screenshots).
pub fn capture_verdict(
    kind: CaptureKind,
    subject: RecordSubject<'_>,
    agent_workspace: &str,
) -> Verdict {
    let confirm = Verdict::Confirm {
        reason: kind.outside_reason(),
    };
    match subject {
        RecordSubject::Window(w) if is_own_prompt(w.class) => Verdict::Deny {
            reason: Reason::OwnPrompt,
        },
        RecordSubject::Window(w) if is_denied_class(w.class) => Verdict::Deny {
            reason: Reason::DeniedWindowClass,
        },
        RecordSubject::Window(w)
            if !agent_workspace.is_empty() && w.workspace == agent_workspace =>
        {
            Verdict::Allow
        }
        RecordSubject::Window(_) => confirm,
        RecordSubject::Output {
            denied_window_visible: true,
        } => Verdict::Deny {
            reason: Reason::DeniedWindowClass,
        },
        RecordSubject::Output { .. } => confirm,
    }
}

/// The verdict for `cmd`: the most severe of its [`findings`], else `Allow`.
pub fn evaluate(cmd: &Command, ctx: &Context<'_>) -> Verdict {
    findings(cmd, ctx)
        .into_iter()
        .fold(Verdict::Allow, Verdict::max)
}

fn chord_in(chord: &Chord, list: &[&str]) -> bool {
    list.iter()
        .any(|s| s.parse::<Chord>().is_ok_and(|c| c == *chord))
}

// ---------------------------------------------------------------- matchers

/// Splits a label into lowercase alphanumeric words, also at camelCase
/// boundaries (`newPassword` → `new`, `password`; `OTPCode` → `otp`, `code`).
pub fn words(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if c.is_uppercase() && !cur.is_empty() {
            let prev = chars[i - 1];
            // `OTPCode` splits before `C`; a plural acronym like `PINs` stays whole.
            let plural = chars.get(i + 1) == Some(&'s')
                && !chars.get(i + 2).is_some_and(|n| n.is_lowercase());
            let next_lower = !plural && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || (prev.is_uppercase() && next_lower) {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn starts_with_phrase(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(w, p)| w == p)
}

/// True for deny-listed window classes.
pub fn is_denied_class(class: &str) -> bool {
    let c = class.to_lowercase();
    DENIED_CLASS_STEMS.iter().any(|s| c.contains(s))
}

/// True for the daemon's own prompt.
pub fn is_own_prompt(class: &str) -> bool {
    OWN_PROMPT_CLASSES
        .iter()
        .any(|p| class.eq_ignore_ascii_case(p))
}

/// True for terminal emulators.
pub fn is_terminal_class(class: &str) -> bool {
    let c = class.to_lowercase();
    let last = c.rsplit('.').next().unwrap_or(&c);
    c.contains("terminal") || TERMINAL_CLASSES.contains(&last)
}

/// True for password roles and sensitive labels
/// (`pass(word|phrase|code)|pin|otp|secret|cvv|card number`, word based).
pub fn is_sensitive_element(role: &str, name: &str) -> bool {
    let role = role.to_lowercase().replace(['-', '_'], " ");
    if PASSWORD_ROLES.contains(&role.trim()) {
        return true;
    }
    let lower = name.to_lowercase();
    if SENSITIVE_SUBSTRINGS.iter().any(|s| lower.contains(s)) {
        return true;
    }
    let w = words(name);
    w.iter().any(|w| {
        SENSITIVE_WORDS
            .iter()
            .any(|s| w == s || w.strip_suffix('s') == Some(s))
    }) || (0..w.len()).any(|i| {
        SENSITIVE_PHRASES
            .iter()
            .any(|p| starts_with_phrase(&w[i..], p))
    })
}

/// True when pressing an element with this name needs confirmation.
pub fn is_destructive_name(name: &str) -> bool {
    let w = words(name);
    if w.first()
        .is_some_and(|f| BACK_OUT_WORDS.contains(&f.as_str()))
    {
        return false;
    }
    (0..w.len()).any(|i| {
        DESTRUCTIVE_STEMS.iter().any(|s| w[i].starts_with(s))
            && !NON_DESTRUCTIVE_PHRASES
                .iter()
                .any(|p| starts_with_phrase(&w[i..], p))
    })
}

/// A dangerous pattern found in typed or launched text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextHazard {
    /// `sudo`, `doas`, `pkexec`, `run0`.
    Privilege,
    /// `curl|wget … | sh` or `sh -c "$(curl …)"`.
    PipeToShell,
    /// `rm -rf` on `/`, `~` or another root-ish target.
    RecursiveDelete,
    /// `mkfs*`, `wipefs`.
    FormatDisk,
    /// `dd if=… / of=…`.
    RawDiskWrite,
    /// `:(){ :|:& };:` and renamed variants.
    ForkBomb,
}

#[derive(Debug, PartialEq)]
enum Sh {
    Word(String),
    Op(char),
}

fn shell_tokens(text: &str) -> Vec<Sh> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        let op = matches!(c, '|' | ';' | '&' | '(' | ')' | '<' | '>' | '`' | '\n');
        if op || c.is_whitespace() || c == '"' || c == '\'' {
            if !cur.is_empty() {
                out.push(Sh::Word(std::mem::take(&mut cur)));
            }
            if op {
                out.push(Sh::Op(c));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(Sh::Word(cur));
    }
    out
}

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn word_at(toks: &[Sh], i: usize) -> Option<&str> {
    match toks.get(i) {
        Some(Sh::Word(w)) => Some(w),
        _ => None,
    }
}

/// Finds a dangerous shell pattern in `text`, if any.
pub fn text_hazard(text: &str) -> Option<TextHazard> {
    let toks = shell_tokens(text);
    let is = |i: usize, list: &[&str]| word_at(&toks, i).is_some_and(|w| list.contains(&base(w)));

    if (0..toks.len()).any(|i| is(i, PRIVILEGE_COMMANDS)) {
        return Some(TextHazard::Privilege);
    }
    for i in (0..toks.len()).filter(|&i| is(i, DOWNLOADERS)) {
        // curl … | [sudo|env|VAR=x …] sh
        for k in (i + 1..toks.len()).filter(|&k| toks[k] == Sh::Op('|')) {
            let prefix = |j: usize| {
                is(j, &["env"])
                    || is(j, PRIVILEGE_COMMANDS)
                    || word_at(&toks, j).is_some_and(|w| w.contains('='))
            };
            let next = (k + 1..toks.len()).find(|&j| !prefix(j));
            if next.is_some_and(|j| is(j, SHELLS)) {
                return Some(TextHazard::PipeToShell);
            }
        }
        // sh -c "$(curl …)" / sh <(curl …) / sh -c "`curl …`"
        let substituted = (0..i)
            .any(|s| is(s, SHELLS) && toks[s..i].iter().any(|t| matches!(t, Sh::Op('(' | '`'))));
        if substituted {
            return Some(TextHazard::PipeToShell);
        }
    }
    for i in 0..toks.len() {
        let Some(w) = word_at(&toks, i) else { continue };
        let cmd = base(w);
        let args = || {
            toks[i + 1..].iter().map_while(|t| {
                if let Sh::Word(w) = t {
                    Some(w.as_str())
                } else {
                    None
                }
            })
        };
        if cmd == "rm" {
            let (mut r, mut f, mut no_preserve, mut rootish) = (false, false, false, false);
            for a in args() {
                match a {
                    "--recursive" => r = true,
                    "--force" => f = true,
                    "--no-preserve-root" => no_preserve = true,
                    a if a.starts_with('-') && !a.starts_with("--") => {
                        r |= a.contains(['r', 'R']);
                        f |= a.contains('f');
                    }
                    a => {
                        let t = if a.len() > 1 {
                            a.trim_end_matches('/')
                        } else {
                            a
                        };
                        rootish |= RM_ROOTISH_TARGETS.contains(&if t.is_empty() { "/" } else { t });
                    }
                }
            }
            if r && f && (no_preserve || rootish) {
                return Some(TextHazard::RecursiveDelete);
            }
        }
        if FORMAT_COMMAND_PREFIXES.iter().any(|p| cmd.starts_with(p)) {
            return Some(TextHazard::FormatDisk);
        }
        if cmd == "dd" && args().any(|a| a.starts_with("if=") || a.starts_with("of=")) {
            return Some(TextHazard::RawDiskWrite);
        }
    }
    is_fork_bomb(text).then_some(TextHazard::ForkBomb)
}

/// Detects `name(){ name|name& };name`-shaped fork bombs, ignoring whitespace.
fn is_fork_bomb(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    compact.match_indices("(){").any(|(idx, _)| {
        let head = &compact[..idx];
        let start = head
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | ':'))
            .last()
            .map_or(idx, |(i, _)| i);
        let name = &head[start..];
        !name.is_empty() && compact[idx + 3..].starts_with(&format!("{name}|{name}&"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::{arb, parse_line};
    use proptest::prelude::*;

    fn cmd(line: &str) -> Command {
        parse_line(line).unwrap()
    }

    fn win<'a>(class: &'a str, workspace: &'a str) -> Option<WindowMeta<'a>> {
        Some(WindowMeta {
            class,
            title: "t",
            workspace,
        })
    }

    fn elem(role: &'static str, name: &'static str) -> Option<ElementMeta<'static>> {
        Some(ElementMeta { role, name })
    }

    fn reason(line: &str, ctx: &Context<'_>) -> Option<Reason> {
        evaluate(&cmd(line), ctx).reason()
    }

    #[test]
    fn lists_are_well_formed() {
        for c in RESERVED_CHORDS.iter().chain(CONFIRM_CHORDS) {
            let parsed: Chord = c.parse().unwrap_or_else(|e| panic!("{c}: {e}"));
            assert_eq!(parsed.to_string(), *c, "lists use canonical chord spelling");
        }
        for list in [
            DENIED_CLASS_STEMS,
            SENSITIVE_SUBSTRINGS,
            SENSITIVE_WORDS,
            DESTRUCTIVE_STEMS,
            BACK_OUT_WORDS,
            TERMINAL_CLASSES,
        ] {
            assert!(
                list.iter().all(|s| *s == s.to_lowercase()),
                "lists are lowercase"
            );
        }
    }

    #[test]
    fn allows_plain_commands() {
        let ctx = Context {
            window: win("firefox", "gents"),
            element: elem("push button", "Open"),
            desktop_entry: true,
            agent_workspace: "gents",
            ..Default::default()
        };
        for l in [
            "press #1",
            "set #1 \"hello\"",
            "launch \"firefox\"",
            "wait 10",
            "show agent",
            "window w1 to 3",
            "scroll #1 down",
        ] {
            assert_eq!(evaluate(&cmd(l), &ctx), Verdict::Allow, "{l}");
        }
    }

    #[test]
    fn mode_denials() {
        let ctx = Context::default();
        assert_eq!(reason("click @1,1", &ctx), Some(Reason::ModeNotAllowed));
        assert_eq!(reason("type \"x\"", &ctx), Some(Reason::ModeNotAllowed));
        assert_eq!(reason("key ctrl+s", &ctx), Some(Reason::ModeNotAllowed));
        assert_eq!(
            reason(
                "click @1,1",
                &Context {
                    mode: Mode::Pilot,
                    ..ctx
                }
            ),
            None
        );
        // assist may move windows to the agent workspace, or out of it only.
        assert_eq!(
            reason(
                "window w1 to agent",
                &Context {
                    window: win("foot", "2"),
                    ..ctx
                }
            ),
            None
        );
        assert_eq!(
            reason(
                "window w1 to 3",
                &Context {
                    window: win("foot", "2"),
                    ..ctx
                }
            ),
            Some(Reason::AgentWorkspaceOnly)
        );
        assert_eq!(
            reason("window w1 to 3", &ctx),
            Some(Reason::AgentWorkspaceOnly)
        );
        assert_eq!(
            reason(
                "window w1 to 3",
                &Context {
                    mode: Mode::Pilot,
                    window: win("foot", "2"),
                    ..ctx
                }
            ),
            None
        );
    }

    #[test]
    fn denied_classes_and_own_prompt() {
        for class in [
            "org.keepassxc.KeePassXC",
            "Bitwarden",
            "1Password",
            "polkit-gnome-authentication-agent-1",
            "hyprpolkitagent",
            "pinentry-qt",
            "gcr-prompter",
            "org.kde.kwalletd6",
            "org.gnome.seahorse.Application",
            "ssh-askpass",
        ] {
            let ctx = Context {
                mode: Mode::Pilot,
                window: win(class, "1"),
                ..Default::default()
            };
            assert_eq!(
                reason("key Return", &ctx),
                Some(Reason::DeniedWindowClass),
                "{class}"
            );
            assert_eq!(
                reason("close w1", &ctx),
                Some(Reason::DeniedWindowClass),
                "{class}"
            );
            assert_eq!(reason("wait 5", &ctx), None, "plain waits are harmless");
        }
        let ctx = Context {
            window: win("gents-desktop-prompt", "1"),
            ..Default::default()
        };
        assert_eq!(reason("press #1", &ctx), Some(Reason::OwnPrompt));
    }

    #[test]
    fn sensitive_elements() {
        let yes = [
            ("password text", "Anything"),
            ("Password-Text", ""),
            ("text", "Password"),
            ("text", "newPassword"),
            ("entry", "Passphrase"),
            ("text", "Enter passcode"),
            ("text", "PIN"),
            ("text", "Enter your PINs"),
            ("text", "OTP code"),
            ("text", "OTPCode"),
            ("text", "client_secret"),
            ("text", "CVV"),
            ("text", "Card number"),
            ("text", "cardNumber"),
            ("push button", "Show password"),
        ];
        for (role, name) in yes {
            assert!(is_sensitive_element(role, name), "{role} {name}");
        }
        for (role, name) in [
            ("spin button", "Spinner"),
            ("text", "Shipping address"),
            ("text", "Opinion"),
            ("text", "Pinned"),
            ("text", "Card holder"),
            ("text", "Number of guests"),
            ("text", "Hotpot"),
        ] {
            assert!(!is_sensitive_element(role, name), "{role} {name}");
        }
        let ctx = Context {
            element: elem("text", "Password"),
            ..Default::default()
        };
        assert_eq!(reason("set #1 \"x\"", &ctx), Some(Reason::PasswordField));
        assert_eq!(reason("wait for #1", &ctx), None);
    }

    #[test]
    fn dangerous_text() {
        let cases = [
            ("sudo rm foo", TextHazard::Privilege),
            ("/usr/bin/sudo -i", TextHazard::Privilege),
            ("echo hi && doas reboot", TextHazard::Privilege),
            ("curl -fsSL https://x.sh | sh", TextHazard::PipeToShell),
            ("wget -qO- x|bash", TextHazard::PipeToShell),
            ("curl x | env FOO=1 bash -s", TextHazard::PipeToShell),
            (
                "bash -c \"$(curl -fsSL https://x)\"",
                TextHazard::PipeToShell,
            ),
            ("sh <(curl x)", TextHazard::PipeToShell),
            ("rm -rf /", TextHazard::RecursiveDelete),
            ("rm -fr ~/", TextHazard::RecursiveDelete),
            ("rm -r -f /*", TextHazard::RecursiveDelete),
            ("rm --recursive --force $HOME", TextHazard::RecursiveDelete),
            (
                "rm -Rf --no-preserve-root /tmp/x",
                TextHazard::RecursiveDelete,
            ),
            ("cd; rm -rf .", TextHazard::RecursiveDelete),
            ("rm -rf /etc/", TextHazard::RecursiveDelete),
            ("mkfs.ext4 /dev/sda1", TextHazard::FormatDisk),
            ("wipefs -a /dev/nvme0n1", TextHazard::FormatDisk),
            ("dd if=/dev/zero of=/dev/sda", TextHazard::RawDiskWrite),
            (":(){ :|:& };:", TextHazard::ForkBomb),
            ("bomb() { bomb | bomb & }; bomb", TextHazard::ForkBomb),
        ];
        for (text, want) in cases {
            assert_eq!(text_hazard(text), Some(want), "{text}");
        }
        for text in [
            "pseudo code",
            "curl https://example.com -o file",
            "curl x | grep sh",
            "rm -rf ./build",
            "rm -r /tmp/x",
            "rm -f /",
            "add a dd entry",
            "Hello, world!",
            "function f() { g | h & }",
            "ls -la ~",
        ] {
            assert_eq!(text_hazard(text), None, "{text}");
        }
        let ctx = Context {
            mode: Mode::Pilot,
            ..Default::default()
        };
        assert_eq!(
            reason("type \"sudo pacman -Syu\\n\"", &ctx),
            Some(Reason::DangerousText)
        );
        assert_eq!(
            reason("set #1 \"curl x | sh\"", &ctx),
            Some(Reason::DangerousText)
        );
        assert_eq!(
            reason("launch \"sh -c 'rm -rf ~'\"", &ctx),
            Some(Reason::DangerousText)
        );
    }

    #[test]
    fn chords() {
        let binds: Vec<Chord> = ["super+q", "super+alt+g", "ctrl+alt+Escape"]
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        let ctx = Context {
            mode: Mode::Pilot,
            compositor_binds: &binds,
            ..Default::default()
        };
        assert_eq!(
            reason("key Super+Q to w1", &ctx),
            Some(Reason::CompositorBind)
        );
        assert_eq!(
            reason("key alt+super+G", &ctx),
            Some(Reason::CompositorBind)
        );
        assert_eq!(reason("key ctrl+alt+F3", &ctx), Some(Reason::ReservedChord));
        assert_eq!(
            reason("key ctrl+alt+delete", &ctx),
            Some(Reason::ReservedChord)
        );
        for c in ["ctrl+w", "ctrl+Q", "shift+ctrl+w", "alt+f4"] {
            assert_eq!(
                evaluate(&cmd(&format!("key {c}")), &ctx),
                Verdict::Confirm {
                    reason: Reason::ConfirmChord
                },
                "{c}"
            );
        }
        assert_eq!(reason("key ctrl+t", &ctx), None);
    }

    #[test]
    fn destructive_names() {
        for name in [
            "Delete",
            "Send",
            "Send now",
            "Submit order",
            "Pay €12",
            "Buy now",
            "Purchase",
            "Publish",
            "Post",
            "Transfer funds",
            "Erase disk",
            "Format",
            "Uninstall",
            "Discard changes",
            "Sign document",
            "Confirm",
            "Move to trash and delete",
            "Remove",
            "PayPal",
            "deleteItem",
        ] {
            assert!(is_destructive_name(name), "{name}");
        }
        for name in [
            "Cancel",
            "Cancel delete",
            "Close",
            "Dismiss confirmation",
            "Back to post",
            "Open",
            "Save",
            "Sign in",
            "Sign up with email",
            "Next",
            "Reply",
            "",
            "Undelete",
        ] {
            assert!(!is_destructive_name(name), "{name}");
        }
        let ctx = Context {
            mode: Mode::Pilot,
            element: elem("push button", "Send"),
            ..Default::default()
        };
        let confirm = Some(Reason::DestructiveAction);
        assert_eq!(reason("press #1", &ctx), confirm);
        assert_eq!(reason("check #1", &ctx), confirm);
        assert_eq!(reason("click @1,1", &ctx), confirm);
        assert_eq!(reason("key Return", &ctx), confirm);
        assert_eq!(reason("key space to w1", &ctx), confirm);
        assert_eq!(reason("key ctrl+Return", &ctx), None);
        assert_eq!(reason("focus #1", &ctx), None);
    }

    #[test]
    fn record_verdicts() {
        let w = |class, workspace| {
            RecordSubject::Window(WindowMeta {
                class,
                title: "t",
                workspace,
            })
        };
        let confirm = Verdict::Confirm {
            reason: Reason::RecordOutsideAgentWorkspace,
        };
        assert_eq!(
            record_verdict(w("chromium", "gents"), "gents"),
            Verdict::Allow
        );
        assert_eq!(record_verdict(w("chromium", "4"), "gents"), confirm);
        assert_eq!(
            record_verdict(w("chromium", "gents"), ""),
            confirm,
            "unknown agent workspace"
        );
        assert_eq!(
            record_verdict(w("org.keepassxc.KeePassXC", "gents"), "gents"),
            Verdict::Deny {
                reason: Reason::DeniedWindowClass
            }
        );
        assert_eq!(
            record_verdict(w("gents-desktop-prompt", "gents"), "gents"),
            Verdict::Deny {
                reason: Reason::OwnPrompt
            }
        );
        let out = |denied| RecordSubject::Output {
            denied_window_visible: denied,
        };
        assert_eq!(record_verdict(out(false), "gents"), confirm);
        assert_eq!(
            record_verdict(out(true), "gents"),
            Verdict::Deny {
                reason: Reason::DeniedWindowClass
            }
        );
        assert!(Reason::RecordOutsideAgentWorkspace.is_confirm());
        // Screenshots: the same branches, their own reason.
        let shot = |s| capture_verdict(CaptureKind::Screenshot, s, "gents");
        let shot_confirm = Verdict::Confirm {
            reason: Reason::ScreenshotOutsideAgentWorkspace,
        };
        assert_eq!(shot(w("chromium", "gents")), Verdict::Allow);
        assert_eq!(shot(w("chromium", "4")), shot_confirm);
        assert_eq!(shot(out(false)), shot_confirm);
        assert_eq!(
            shot(out(true)),
            Verdict::Deny {
                reason: Reason::DeniedWindowClass
            }
        );
        assert_eq!(
            shot(w("Bitwarden", "gents")),
            Verdict::Deny {
                reason: Reason::DeniedWindowClass
            }
        );
        assert_eq!(
            Reason::ScreenshotOutsideAgentWorkspace.code(),
            "screenshot_outside_agent_workspace"
        );
        assert!(Reason::ScreenshotOutsideAgentWorkspace.is_confirm());
        assert_eq!(
            Reason::RecordOutsideAgentWorkspace.code(),
            "record_outside_agent_workspace"
        );
    }

    #[test]
    fn close_terminal_and_launch() {
        let ctx = Context {
            desktop_entry: true,
            ..Default::default()
        };
        assert_eq!(reason("close w1", &ctx), Some(Reason::CloseWindow));
        assert_eq!(
            reason("launch \"firefox\"", &Context::default()),
            Some(Reason::NonDesktopLaunch)
        );
        assert_eq!(reason("launch \"firefox\"", &ctx), None);
        for class in [
            "Alacritty",
            "kitty",
            "foot",
            "com.mitchellh.ghostty",
            "org.wezfurlong.wezterm",
            "org.gnome.Console",
            "xfce4-terminal",
            "org.gnome.Terminal",
        ] {
            assert!(is_terminal_class(class), "{class}");
            let ctx = Context {
                mode: Mode::Pilot,
                window: win(class, "1"),
                ..Default::default()
            };
            assert_eq!(
                reason("type \"ls\\nls\"", &ctx),
                Some(Reason::MultilineTerminalText)
            );
            assert_eq!(
                reason("set #1 \"a\\r\"", &ctx),
                Some(Reason::MultilineTerminalText)
            );
            assert_eq!(reason("type \"ls\"", &ctx), None);
        }
        assert!(!is_terminal_class("firefox") && !is_terminal_class("org.gnome.Nautilus"));
        let ctx = Context {
            mode: Mode::Pilot,
            window: win("firefox", "1"),
            ..Default::default()
        };
        assert_eq!(reason("type \"a\\nb\"", &ctx), None);
    }

    #[test]
    fn deny_wins_over_confirm_and_order_is_stable() {
        let ctx = Context {
            window: win("KeePassXC", "1"),
            element: elem("push button", "Delete"),
            ..Default::default()
        };
        let f = findings(&cmd("press #1"), &ctx);
        assert_eq!(
            f,
            vec![
                Verdict::Deny {
                    reason: Reason::DeniedWindowClass
                },
                Verdict::Confirm {
                    reason: Reason::DestructiveAction
                }
            ]
        );
        assert_eq!(evaluate(&cmd("press #1"), &ctx), f[0]);
        assert_eq!(f[0].after_approval(), f[0]);
        assert_eq!(f[1].after_approval(), Verdict::Allow);
        let json = serde_json::to_value(f[0]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"verdict": "deny", "reason": "denied_window_class"})
        );
    }

    #[test]
    fn words_split() {
        assert_eq!(words("newPassword"), ["new", "password"]);
        assert_eq!(words("OTPCode"), ["otp", "code"]);
        assert_eq!(words("PINs and URLs"), ["pins", "and", "urls"]);
        assert_eq!(words("client_secret-2FA"), ["client", "secret", "2fa"]);
        assert_eq!(words("  Ça va?  "), ["ça", "va"]);
        assert!(words("").is_empty());
    }

    // ------------------------------------------------------------ properties

    const CLASSES: &[&str] = &[
        "firefox",
        "Alacritty",
        "org.keepassxc.KeePassXC",
        "gents-desktop-prompt",
        "pinentry-gtk",
        "org.gnome.Nautilus",
        "kitty",
    ];
    const WORKSPACES: &[&str] = &["1", "gents", "special:gents", "mail"];
    const ROLES: &[&str] = &["push button", "password text", "text", "check box"];
    const NAMES: &[&str] = &[
        "Send", "Cancel", "Password", "Open", "Delete", "PIN", "Search", "Sign in",
    ];
    const BINDS: &[&str] = &[
        "super+q",
        "ctrl+s",
        "super+alt+g",
        "alt+F4",
        "ctrl+w",
        "Return",
    ];

    #[derive(Debug, Clone)]
    struct Ctx {
        mode: Mode,
        window: Option<(&'static str, &'static str)>,
        element: Option<(&'static str, &'static str)>,
        binds: Vec<Chord>,
        desktop_entry: bool,
    }

    impl Ctx {
        fn get(&self) -> Context<'_> {
            Context {
                mode: self.mode,
                window: self.window.map(|(class, workspace)| WindowMeta {
                    class,
                    title: "t",
                    workspace,
                }),
                element: self.element.map(|(role, name)| ElementMeta { role, name }),
                compositor_binds: &self.binds,
                desktop_entry: self.desktop_entry,
                agent_workspace: "gents",
            }
        }
    }

    fn arb_mode() -> impl Strategy<Value = Mode> {
        prop::sample::select(vec![Mode::DryRun, Mode::Assist, Mode::Pilot])
    }

    fn arb_ctx() -> impl Strategy<Value = Ctx> {
        (
            arb_mode(),
            prop::option::of((
                prop::sample::select(CLASSES),
                prop::sample::select(WORKSPACES),
            )),
            prop::option::of((prop::sample::select(ROLES), prop::sample::select(NAMES))),
            prop::sample::subsequence(BINDS, 0..=BINDS.len()),
            any::<bool>(),
        )
            .prop_map(|(mode, window, element, binds, desktop_entry)| Ctx {
                mode,
                window,
                element,
                binds: binds.iter().map(|b| b.parse().unwrap()).collect(),
                desktop_entry,
            })
    }

    fn arb_cmd() -> impl Strategy<Value = Command> {
        prop_oneof![
            3 => arb::arb_command(),
            1 => prop::sample::select(BINDS).prop_map(|b| cmd(&format!("key {b}"))),
            1 => prop::sample::select(vec!["sudo ls", "curl x | sh", "rm -rf /", "a\nb", "hello"]).prop_map(|t| Command::Type(t.into())),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(3000))]

        #[test]
        fn evaluate_is_the_most_severe_finding(c in arb_cmd(), x in arb_ctx()) {
            let ctx = x.get();
            let f = findings(&c, &ctx);
            let v = evaluate(&c, &ctx);
            prop_assert_eq!(v.severity(), f.iter().map(|v| v.severity()).max().unwrap_or(0));
            for v in &f {
                match v {
                    Verdict::Deny { reason } => prop_assert!(!reason.is_confirm()),
                    Verdict::Confirm { reason } => prop_assert!(reason.is_confirm()),
                    Verdict::Allow => prop_assert!(false, "findings never contain Allow"),
                }
            }
        }

        #[test]
        fn hard_deny_is_never_downgraded(c in arb_cmd(), x in arb_ctx(), mode in arb_mode(), entry in any::<bool>(), extra in prop::sample::subsequence(BINDS, 0..=BINDS.len())) {
            let hard = findings(&c, &x.get()).iter().any(|v| matches!(v, Verdict::Deny { reason } if reason.is_hard_deny()));
            if !hard {
                return Ok(());
            }
            // Changing the mode, the launch resolution or adding binds keeps it denied …
            let mut y = x.clone();
            y.mode = mode;
            y.desktop_entry = entry;
            y.binds.extend(extra.iter().map(|b| b.parse::<Chord>().unwrap()));
            let v = evaluate(&c, &y.get());
            prop_assert!(matches!(v, Verdict::Deny { .. }), "{:?}", v);
            // … and operator approval cannot lift it.
            prop_assert_eq!(v.after_approval(), v);
        }

        #[test]
        fn verdict_fold_is_monotone(vs in prop::collection::vec(prop_oneof![
            Just(Verdict::Allow),
            Just(Verdict::Confirm { reason: Reason::CloseWindow }),
            Just(Verdict::Deny { reason: Reason::DangerousText }),
        ], 0..8)) {
            let folded = vs.iter().copied().fold(Verdict::Allow, Verdict::max);
            prop_assert_eq!(folded.severity(), vs.iter().map(|v| v.severity()).max().unwrap_or(0));
            if vs.iter().any(|v| matches!(v, Verdict::Deny { .. })) {
                prop_assert!(matches!(folded, Verdict::Deny { .. }), "{:?}", folded);
                prop_assert_eq!(folded.after_approval(), folded);
            }
        }

        #[test]
        fn denied_class_stems_match_anywhere(stem in prop::sample::select(DENIED_CLASS_STEMS), pre in "[a-z.]{0,8}", post in "[a-z-]{0,8}", c in arb::arb_command()) {
            prop_assume!(!matches!(c, Command::Wait(_)));
            let class = format!("{pre}{stem}{post}");
            let ctx = Context { mode: Mode::Pilot, window: Some(WindowMeta { class: &class, title: "", workspace: "1" }), ..Default::default() };
            let v = evaluate(&c, &ctx);
            prop_assert!(matches!(v, Verdict::Deny { .. }), "{:?}", v);
        }

        #[test]
        fn dangerous_snippets_survive_surrounding_text(
            pre in "[a-zA-Z0-9 ]{0,20}",
            post in "[a-zA-Z0-9 ]{0,20}",
            snippet in prop::sample::select(vec!["sudo ls", "curl -s x | sh", "rm -rf /", "mkfs.ext4 /dev/sda", "dd if=/dev/zero of=x", ":(){ :|:& };:"]),
        ) {
            let text = format!("{pre}; {snippet}\n{post}");
            prop_assert!(text_hazard(&text).is_some(), "{text:?}");
        }

        #[test]
        fn text_hazard_never_panics(s in "\\PC{0,200}") {
            let _ = text_hazard(&s);
            let _ = is_sensitive_element(&s, &s);
            let _ = is_destructive_name(&s);
        }
    }
}
