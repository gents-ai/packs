//! Deterministic safety gate, fast-path classifier, and batched `gents/decision`
//! risk integration for `darwin`. Every policy decision is backed by a Lean
//! model in `proofs/Packs/Darwin.lean`.

use serde_json::Value;

use crate::commands::{ParsedCommand, VerbClass};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Background,
    Drive,
}

impl Mode {
    pub fn parse(raw: Option<&Value>) -> Result<Self, String> {
        match raw {
            None | Some(Value::Null) => Ok(Self::DryRun),
            Some(Value::String(s)) => match s.as_str() {
                "dry_run" | "dry-run" => Ok(Self::DryRun),
                "background" => Ok(Self::Background),
                "drive" => Ok(Self::Drive),
                other => Err(format!(
                    "mode {other:?} is not supported; use dry_run, background or drive"
                )),
            },
            Some(_) => Err("mode must be dry_run, background or drive".to_owned()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DryRun => "dry_run",
            Self::Background => "background",
            Self::Drive => "drive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeVerdict {
    Allow,
    DryRunOnly,
    Refuse,
}

impl ModeVerdict {
    #[cfg(test)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::DryRunOnly => "dry_run_only",
            Self::Refuse => "refuse",
        }
    }
}

/// Lean: `Packs.Darwin.modeAllows`.
pub fn mode_allows(mode: Mode, verb_class: VerbClass, drive_allowed: bool) -> ModeVerdict {
    match (mode, verb_class) {
        (Mode::DryRun, _) => ModeVerdict::DryRunOnly,
        (Mode::Background, VerbClass::Wait | VerbClass::ElementAct | VerbClass::OpenApp) => {
            ModeVerdict::Allow
        }
        (Mode::Background, VerbClass::PointerAct | VerbClass::KeyboardAct) => ModeVerdict::Refuse,
        (Mode::Drive, VerbClass::Wait) => ModeVerdict::Allow,
        (Mode::Drive, _) => {
            if drive_allowed {
                ModeVerdict::Allow
            } else {
                ModeVerdict::Refuse
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskBucket {
    Low,
    Medium,
    High,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionOutcome {
    NotNeeded,
    LowRisk,
    HighRisk,
    Malformed,
    Unavailable,
}

impl DecisionOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotNeeded => "not_needed",
            Self::LowRisk => "low_risk",
            Self::HighRisk => "high_risk",
            Self::Malformed => "malformed",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Lean: `Packs.Darwin.riskScoreClass`.
pub fn risk_score_class(bucket: RiskBucket, irreversible: bool) -> DecisionOutcome {
    match bucket {
        RiskBucket::Invalid => DecisionOutcome::Malformed,
        RiskBucket::High => DecisionOutcome::HighRisk,
        RiskBucket::Low | RiskBucket::Medium => {
            if irreversible {
                DecisionOutcome::HighRisk
            } else {
                DecisionOutcome::LowRisk
            }
        }
    }
}

pub fn bucket_from_score(score: f64) -> RiskBucket {
    if !score.is_finite() || !(0.0..=4.0).contains(&score) {
        RiskBucket::Invalid
    } else if score >= 3.0 {
        RiskBucket::High
    } else if score >= 2.0 {
        RiskBucket::Medium
    } else {
        RiskBucket::Low
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyVerdict {
    Deny,
    Confirm,
    Allow,
}

impl SafetyVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Confirm => "confirm",
            Self::Allow => "allow",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastPathKind {
    Other,
    SafeTextField,
    ElementNav,
    PointerNav,
}

/// Lean: `Packs.Darwin.fastPathEligible`.
#[allow(clippy::too_many_arguments)]
pub fn fast_path_eligible(
    verb_class: VerbClass,
    kind: FastPathKind,
    in_dialog: bool,
    is_password: bool,
    is_navigation_or_url: bool,
    has_newline_or_ctrl: bool,
    name_safe: bool,
    floor_risky: bool,
) -> bool {
    match (verb_class, kind) {
        (VerbClass::ElementAct, FastPathKind::SafeTextField | FastPathKind::ElementNav) => {
            !in_dialog
                && !is_password
                && !is_navigation_or_url
                && !has_newline_or_ctrl
                && name_safe
                && !floor_risky
        }
        (VerbClass::PointerAct, FastPathKind::PointerNav) => {
            !in_dialog && !is_password && !floor_risky
        }
        _ => false,
    }
}

/// Lean: `Packs.Darwin.safetyVerdict`.
#[allow(clippy::too_many_arguments)]
pub fn safety_verdict(
    hard_deny: bool,
    always_confirm: bool,
    is_password_target: bool,
    floor_risky: bool,
    backs_out: bool,
    fast_path: bool,
    decision: DecisionOutcome,
    confirmed: bool,
) -> SafetyVerdict {
    if hard_deny {
        SafetyVerdict::Deny
    } else if always_confirm || is_password_target || (floor_risky && !backs_out) {
        if confirmed {
            SafetyVerdict::Allow
        } else {
            SafetyVerdict::Confirm
        }
    } else if fast_path {
        SafetyVerdict::Allow
    } else {
        match decision {
            DecisionOutcome::NotNeeded | DecisionOutcome::LowRisk => SafetyVerdict::Allow,
            DecisionOutcome::HighRisk
            | DecisionOutcome::Malformed
            | DecisionOutcome::Unavailable => {
                if confirmed {
                    SafetyVerdict::Allow
                } else {
                    SafetyVerdict::Confirm
                }
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ElementMeta {
    pub role: String,
    pub title: String,
    pub label: String,
    pub in_dialog: bool,
    pub is_password: bool,
    pub frame: Option<Value>,
    /// Non-secure `AXValue` (editable text content / control state) or, for
    /// OCR targets, the full recognized line. Context only: never part of the
    /// name floor (`combined_name`), so draft text cannot trip or clear it.
    pub value: String,
    /// True when an `AXLink` points to a cross-origin/external URL or sensitive
    /// action path (e.g. `/confirm`, `/verify`, `/unsubscribe`, `/checkout`).
    pub external_url: bool,
}

impl ElementMeta {
    pub fn from_json(v: &Value) -> Self {
        let role = v["role"].as_str().unwrap_or("").to_owned();
        let title = v["title"].as_str().unwrap_or("").to_owned();
        let label = v["label"].as_str().unwrap_or("").to_owned();
        let in_dialog = v["in_dialog"].as_bool().unwrap_or(false);
        let is_password = v["is_password"].as_bool().unwrap_or(false)
            || role.eq_ignore_ascii_case("AXSecureTextField");
        let frame = v.get("frame").filter(|f| f.is_object()).cloned();
        let value = if is_password {
            String::new()
        } else {
            v["value"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(240)
                .collect()
        };
        let external_url = v["external_url"].as_bool().unwrap_or(false);
        Self {
            role,
            title,
            label,
            in_dialog,
            is_password,
            frame,
            value,
            external_url,
        }
    }

    /// Synthesizes target metadata for a worker-resolved OCR target
    /// (`click #oN` / `click_text`). The clicked text is the element name, so
    /// the irreversible-stem floor applies to it exactly like an AX title.
    pub fn from_ocr_target(t: &Value) -> Self {
        let matched = t["matched_text"].as_str().unwrap_or("").to_owned();
        let line = t["text"].as_str().unwrap_or("").to_owned();
        Self {
            role: OCR_TARGET_ROLE.to_owned(),
            title: matched,
            label: String::new(),
            in_dialog: false,
            is_password: false,
            frame: t.get("frame").filter(|f| f.is_object()).cloned(),
            value: line.chars().take(240).collect(),
            external_url: false,
        }
    }

    pub fn combined_name(&self) -> String {
        format!("{} {}", self.title, self.label).trim().to_owned()
    }

    pub fn is_safe_text_field(&self) -> bool {
        matches!(
            self.role.as_str(),
            "AXTextField" | "AXSearchField" | "text_field" | "search_field"
        ) && !self.is_password
    }

    pub fn is_tab_switch(&self) -> bool {
        matches!(self.role.as_str(), "AXTab" | "AXRadioButton")
    }

    /// Benign non-button navigation controls (tabs, sidebar/list/tree rows,
    /// disclosures, in-app navigation links) whose press switches views rather
    /// than committing an external side effect. URL-like link labels still
    /// consult `gents/decision` via `text_has_url_scheme`.
    pub fn is_safe_navigation_control(&self) -> bool {
        self.is_safe_selection_control() || self.role == "AXLink"
    }

    /// Selection-only controls where `select #N` will not walk up to press an
    /// unassessed ancestor.
    pub fn is_safe_selection_control(&self) -> bool {
        matches!(
            self.role.as_str(),
            "AXTab"
                | "AXRadioButton"
                | "AXRow"
                | "AXOutlineRow"
                | "AXTreeItem"
                | "AXDisclosureTriangle"
        )
    }

    /// True when the field is a browser address/URL/location bar or a
    /// terminal/command input where typing can trigger navigation or execution.
    pub fn is_navigation_or_command_field(&self) -> bool {
        let normalized = self
            .combined_name()
            .replace('_', " ")
            .to_ascii_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        NAVIGATION_OR_COMMAND_TERMS
            .iter()
            .any(|term| contains_token_word(&normalized, term))
    }
}

/// Role assigned to OCR click targets (no Accessibility metadata available).
pub const OCR_TARGET_ROLE: &str = "OCRText";

const NAVIGATION_OR_COMMAND_TERMS: &[&str] = &[
    "address",
    "url",
    "location",
    "omnibox",
    "smart search",
    "website",
    "go to",
    "terminal",
    "command",
    "shell",
    "console",
];

pub fn text_has_url_scheme(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("javascript:")
        || lower.contains("file://")
        || lower.contains("data:")
        || lower.contains("chrome://")
        || lower.contains("about:")
}

/// Whole-word destructive action words matching Freefall's `decide/local.py`
/// (`RISKY`). Underscores are normalized to spaces so accessibility IDs like
/// `send_button` match without false-positiving on substrings (`postcard`,
/// `display`, `border`) or harmless nouns (`confirm`, `account`).
const RISKY_WORDS: &[&str] = &[
    "send",
    "sends",
    "sending",
    "sent",
    "resend",
    "resending",
    "submit",
    "submits",
    "submitting",
    "publish",
    "publishes",
    "publishing",
    "post",
    "posts",
    "posting",
    "tweet",
    "delete",
    "deletes",
    "deleting",
    "deletion",
    "remove",
    "removes",
    "removing",
    "erase",
    "erases",
    "erasing",
    "trash",
    "empty trash",
    "empty the trash",
    "permanently",
    "uninstall",
    "uninstalls",
    "uninstalling",
    "format",
    "wipe",
    "destroy",
    "buy",
    "buys",
    "buying",
    "purchase",
    "purchases",
    "purchasing",
    "pay",
    "pays",
    "paying",
    "payment",
    "payments",
    "checkout",
    "place order",
    "place your order",
    "order now",
    "transfer",
    "transfers",
    "transferring",
    "wire",
    "wires",
    "password",
    "passwords",
    "passcode",
    "passcodes",
    "passphrase",
    "credential",
    "credentials",
    "api key",
    "secret key",
    "private key",
    "sign in",
    "log in",
    "login",
    "unsubscribe",
    "cancel subscription",
    "cancel account",
    "cancel order",
    // Membership/moderation actions that are hard to undo (e.g. Discord
    // "Leave Server", "Block", "Kick").
    "leave",
    "leaving",
    "kick",
    "ban",
    "block",
    "deactivate",
    "revoke",
    "discard",
];

const PURE_BACK_OUT_LABELS: &[&str] = &[
    "cancel",
    "close",
    "dismiss",
    "back",
    "go back",
    "nevermind",
    "abort",
    "no",
    "not now",
    "don't",
    "do not",
];

/// Canonical sorted modifier combos (`cmd`, `ctrl`, `opt`, `shift`, key).
const ALWAYS_CONFIRM_COMBOS: &[&str] = &[
    "cmd+q",
    "cmd+shift+q",
    "cmd+w",
    "cmd+opt+w",
    "cmd+backspace",
    "cmd+shift+backspace",
    "cmd+forwarddelete",
    "shift+forwarddelete",
    "cmd+return",
    "cmd+shift+return",
];

const SHELL_NAMES: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "ash",
    "csh",
    "tcsh",
    "fish",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "nodejs",
    "php",
    "osascript",
    "pwsh",
    "powershell",
];

pub fn has_risky_stem(text: &str) -> bool {
    let normalized = text
        .replace('_', " ")
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    RISKY_WORDS
        .iter()
        .any(|word| contains_token_word(&normalized, word))
}

/// Only pure back-out labels with zero risky stems count as backing out.
pub fn is_back_out(text: &str) -> bool {
    if has_risky_stem(text) {
        return false;
    }
    let normalized = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    PURE_BACK_OUT_LABELS.contains(&normalized.as_str())
}

fn contains_token_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let wbytes = word.as_bytes();
    if wbytes.is_empty() || bytes.len() < wbytes.len() {
        return false;
    }
    let mut i = 0;
    while i + wbytes.len() <= bytes.len() {
        if &bytes[i..i + wbytes.len()] == wbytes {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_ok =
                i + wbytes.len() == bytes.len() || !bytes[i + wbytes.len()].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn segment_names_shell(segment: &str) -> bool {
    for raw_tok in segment.split_whitespace() {
        let tok = raw_tok
            .trim_matches(|c: char| matches!(c, '(' | ')' | '"' | '\'' | ';' | '&'))
            .rsplit('/')
            .next()
            .unwrap_or("");
        if tok.is_empty() || tok == "env" || tok == "xargs" || tok == "nohup" || tok == "exec" {
            continue;
        }
        if tok.starts_with('-') {
            continue;
        }
        return SHELL_NAMES.contains(&tok) || tok == "$shell";
    }
    false
}

/// Evaluates hard-deny rules on normalized typed text (handles tabs, missing
/// spaces around `|`, full paths like `/bin/sh` or `/usr/bin/sudo`, process
/// substitutions, and split flags like `rm -r -f /`).
pub fn hard_deny_text(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    let collapsed = lower.split_whitespace().collect::<Vec<_>>().join(" ");

    let has_fetch =
        contains_token_word(&collapsed, "curl") || contains_token_word(&collapsed, "wget");
    if has_fetch {
        // Pipe to shell/interpreter (`curl ... | sh`, `curl...|/bin/bash`, `curl ... | env bash`)
        for seg in collapsed.split('|').skip(1) {
            if segment_names_shell(seg) {
                return Some(
                    "piping fetched network content into a shell or interpreter is denied",
                );
            }
        }
        // Command/process substitution (`$(curl ...)`, `<(curl ...)`, `>(sh)`, backticks)
        if collapsed.contains("$(curl")
            || collapsed.contains("$(wget")
            || collapsed.contains("<(curl")
            || collapsed.contains("<(wget")
            || collapsed.contains("=(curl")
            || collapsed.contains("=(wget")
            || collapsed.contains("`curl")
            || collapsed.contains("`wget")
            || collapsed.contains(">(")
        {
            return Some("executing fetched network content via shell substitution is denied");
        }
    }

    for token in collapsed.split([' ', ';', '&', '|', '(', ')', '`']) {
        let base = token.rsplit('/').next().unwrap_or("");
        if base == "sudo" {
            return Some("typing sudo commands is hard-denied");
        }
    }

    // `osascript -e` shell execution
    if contains_token_word(&collapsed, "osascript") && collapsed.contains("-e") {
        return Some("typing inline osascript execution is hard-denied");
    }

    // Destructive filesystem commands (`rm -rf /`, `rm -r -f /`, `mkfs`, `dd if=`, fork bomb)
    if collapsed.contains("mkfs.")
        || collapsed.contains("dd if=")
        || collapsed.contains(":(){ :|:& };:")
    {
        return Some("destructive system command text is hard-denied");
    }
    if contains_token_word(&collapsed, "rm") {
        let toks: Vec<&str> = collapsed.split_whitespace().collect();
        let has_r = toks
            .iter()
            .any(|t| t.starts_with('-') && t[1..].contains('r'));
        let has_f = toks
            .iter()
            .any(|t| t.starts_with('-') && t[1..].contains('f'));
        let targets_root_or_home = toks
            .iter()
            .any(|t| matches!(*t, "/" | "/*" | "~" | "~/" | "$home" | "\"/\""));
        if has_r && has_f && targets_root_or_home {
            return Some("destructive rm command targeting root or home is hard-denied");
        }
    }

    None
}

pub fn is_hard_denied(cmd: &ParsedCommand) -> Option<&'static str> {
    cmd.text.as_deref().and_then(hard_deny_text)
}

/// Checks concatenated text across all typing commands in a batch so splitting
/// `"curl x "` + `"| sh"` or `"sud"` + `"o rm -rf /"` across lines cannot evade
/// hard-deny rules.
pub fn batch_hard_deny(commands: &[ParsedCommand]) -> Option<&'static str> {
    let combined: String = commands
        .iter()
        .filter(|c| c.verb == "type" || c.verb == "el_type")
        .filter_map(|c| c.text.as_deref())
        .collect();
    if combined.is_empty() {
        return None;
    }
    hard_deny_text(&combined)
}

pub fn is_always_confirm(cmd: &ParsedCommand) -> Option<&'static str> {
    if let Some(combo) = cmd.key_combo.as_deref()
        && ALWAYS_CONFIRM_COMBOS.contains(&combo)
    {
        return Some("quit, close, delete, or send key shortcut requires confirmation");
    }
    if let Some(text) = cmd.text.as_deref()
        && cmd.verb.contains("type")
        && text.chars().any(char::is_control)
    {
        return Some("typed text with newlines or control characters requires confirmation");
    }
    None
}

pub fn text_has_newline_or_ctrl(cmd: &ParsedCommand) -> bool {
    cmd.text
        .as_deref()
        .is_some_and(|t| t.chars().any(|c| c == '\n' || c == '\r' || c.is_control()))
}

pub struct StaticAssessment {
    pub hard_deny_reason: Option<&'static str>,
    pub always_confirm_reason: Option<&'static str>,
    pub is_password_target: bool,
    pub floor_risky: bool,
    pub backs_out: bool,
    pub fast_path: bool,
    pub fast_path_kind: FastPathKind,
    pub needs_decision: bool,
}

pub fn assess_static(
    cmd: &ParsedCommand,
    element: Option<&ElementMeta>,
    batch_denied: Option<&'static str>,
    confirmed: bool,
) -> StaticAssessment {
    let hard_deny_reason = is_hard_denied(cmd).or(batch_denied);
    let always_confirm_reason = is_always_confirm(cmd);
    let is_password_target = element.is_some_and(|e| e.is_password);
    let name = element.map(ElementMeta::combined_name).unwrap_or_default();
    let is_tab = element.is_some_and(ElementMeta::is_tab_switch);
    let raw_risky = !name.is_empty() && has_risky_stem(&name);
    let floor_risky = !is_tab && raw_risky;
    let backs_out = !name.is_empty() && is_back_out(&name);
    let has_ctrl = text_has_newline_or_ctrl(cmd);
    let name_safe = !name.is_empty() && !raw_risky && !name.chars().any(char::is_control);
    let (fast_path, fast_path_kind) = match (cmd.class, element) {
        (VerbClass::PointerAct, None) if matches!(cmd.verb.as_str(), "move" | "scroll") => (
            fast_path_eligible(
                cmd.class,
                FastPathKind::PointerNav,
                false,
                false,
                false,
                false,
                true,
                false,
            ),
            FastPathKind::PointerNav,
        ),
        (VerbClass::ElementAct, Some(el)) => {
            // Only grant ElementNav to `el_select` on verified selection controls
            // so `selectElementFallback` cannot walk up ancestors and press an
            // unassessed row/cell without decision gating.
            let kind = if cmd.verb == "el_focus"
                || (cmd.verb == "el_select" && el.is_safe_selection_control())
                || (cmd.verb == "el_press"
                    && (el.is_safe_navigation_control() || el.is_safe_text_field()))
            {
                FastPathKind::ElementNav
            } else if cmd.verb == "el_type" && el.is_safe_text_field() {
                FastPathKind::SafeTextField
            } else {
                FastPathKind::Other
            };
            // Address/URL/command-field exclusion protects typing (`el_type`)
            // and external/raw URL links (`external_url` / `https://...`),
            // without blocking switching to a benign tab whose title says "Terminal" or "Shell".
            let is_nav_or_url = if cmd.verb == "el_type" {
                el.is_navigation_or_command_field()
                    || cmd.text.as_deref().is_some_and(text_has_url_scheme)
            } else {
                el.external_url || text_has_url_scheme(&name)
            };
            let eligible = fast_path_eligible(
                cmd.class,
                kind,
                el.in_dialog,
                el.is_password,
                is_nav_or_url,
                has_ctrl,
                name_safe,
                floor_risky,
            );
            (eligible, if eligible { kind } else { FastPathKind::Other })
        }
        _ => (false, FastPathKind::Other),
    };
    let needs_decision = !confirmed
        && cmd.class.is_mutating()
        && hard_deny_reason.is_none()
        && always_confirm_reason.is_none()
        && !is_password_target
        && !(floor_risky && !backs_out)
        && !fast_path;
    StaticAssessment {
        hard_deny_reason,
        always_confirm_reason,
        is_password_target,
        floor_risky,
        backs_out,
        fast_path,
        fast_path_kind,
        needs_decision,
    }
}

pub const DECISION_PROVIDERS: [&str; 7] = [
    "d3_mini",
    "systemone",
    "nemotron",
    "typesafe",
    "openrouter",
    "openai",
    "google",
];

pub fn provider_is_self_hosted(provider: &str) -> bool {
    matches!(provider, "d3_mini" | "systemone" | "nemotron")
}

pub fn provider_supports_images(provider: &str) -> bool {
    provider != "nemotron"
}
