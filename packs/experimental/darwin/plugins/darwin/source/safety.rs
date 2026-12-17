//! Deterministic safety gate, fast-path classifier, and batched `gents/decision`
//! risk integration for `darwin`. Every policy decision is backed by a Lean
//! model in `proofs/Packs/Darwin.lean`.

use serde_json::{Map, Value, json};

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
        (_, VerbClass::Observe | VerbClass::Stop) => ModeVerdict::Allow,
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

/// Lean: `Packs.Darwin.fastPathEligible`.
pub fn fast_path_eligible(
    verb_class: VerbClass,
    in_dialog: bool,
    is_password: bool,
    is_safe_text_field: bool,
    has_newline_or_ctrl: bool,
    name_safe: bool,
    floor_risky: bool,
) -> bool {
    matches!(verb_class, VerbClass::ElementAct)
        && !in_dialog
        && !is_password
        && is_safe_text_field
        && !has_newline_or_ctrl
        && name_safe
        && !floor_risky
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginRound {
    Help,
    Unavailable,
    CallDecision,
    CallWorker,
    Finish,
}

/// Lean: `Packs.Darwin.pluginRound`.
pub fn plugin_round(
    is_help: bool,
    has_worker: bool,
    needs_decision: bool,
    has_decision_results: bool,
    decision_available: bool,
    has_worker_results: bool,
) -> PluginRound {
    if is_help {
        PluginRound::Help
    } else if !has_worker {
        PluginRound::Unavailable
    } else if has_worker_results {
        PluginRound::Finish
    } else if needs_decision && !has_decision_results && decision_available {
        PluginRound::CallDecision
    } else {
        PluginRound::CallWorker
    }
}

#[derive(Debug, Clone, Default)]
pub struct ElementMeta {
    pub role: String,
    pub title: String,
    pub label: String,
    pub in_dialog: bool,
    pub is_password: bool,
}

impl ElementMeta {
    pub fn from_json(v: &Value) -> Self {
        let role = v["role"].as_str().unwrap_or("").to_owned();
        let title = v["title"].as_str().unwrap_or("").to_owned();
        let label = v["label"].as_str().unwrap_or("").to_owned();
        let in_dialog = v["in_dialog"].as_bool().unwrap_or(false);
        let is_password = v["is_password"].as_bool().unwrap_or(false)
            || role.eq_ignore_ascii_case("AXSecureTextField");
        Self {
            role,
            title,
            label,
            in_dialog,
            is_password,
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
    "sh", "bash", "zsh", "dash", "ksh", "ash", "csh", "tcsh", "fish", "python", "python3",
    "perl", "ruby", "node", "nodejs", "php", "osascript", "pwsh", "powershell",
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
            let after_ok = i + wbytes.len() == bytes.len()
                || !bytes[i + wbytes.len()].is_ascii_alphanumeric();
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

    let has_fetch = contains_token_word(&collapsed, "curl") || contains_token_word(&collapsed, "wget");
    if has_fetch {
        // Pipe to shell/interpreter (`curl ... | sh`, `curl...|/bin/bash`, `curl ... | env bash`)
        for seg in collapsed.split('|').skip(1) {
            if segment_names_shell(seg) {
                return Some("piping fetched network content into a shell or interpreter is denied");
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

    // `sudo` anywhere as a command token (including `/usr/bin/sudo`, `&&sudo`, `;sudo`, `sudo\t`)
    for token in collapsed.split(|c: char| matches!(c, ' ' | ';' | '&' | '|' | '(' | ')' | '`')) {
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
    if let Some(combo) = cmd.key_combo.as_deref() {
        if ALWAYS_CONFIRM_COMBOS.contains(&combo) {
            return Some("quit, close, delete, or send key shortcut requires confirmation");
        }
    }
    if let Some(text) = cmd.text.as_deref() {
        if cmd.verb.contains("type") && text.chars().any(char::is_control) {
            return Some("typed text with newlines or control characters requires confirmation");
        }
    }
    None
}

pub fn text_has_newline_or_ctrl(cmd: &ParsedCommand) -> bool {
    cmd.text.as_deref().is_some_and(|t| {
        t.chars()
            .any(|c| c == '\n' || c == '\r' || c.is_control())
    })
}

pub struct StaticAssessment {
    pub hard_deny_reason: Option<&'static str>,
    pub always_confirm_reason: Option<&'static str>,
    pub is_password_target: bool,
    pub floor_risky: bool,
    pub backs_out: bool,
    pub fast_path: bool,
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
    let floor_risky = !is_tab && !name.is_empty() && has_risky_stem(&name);
    let backs_out = !name.is_empty() && is_back_out(&name);
    let has_ctrl = text_has_newline_or_ctrl(cmd);
    let name_safe = !name.is_empty() && !floor_risky && !name.chars().any(char::is_control);
    let fast_path = match element {
        Some(el) => fast_path_eligible(
            cmd.class,
            el.in_dialog,
            el.is_password,
            el.is_safe_text_field(),
            has_ctrl,
            name_safe,
            floor_risky,
        ),
        None => false,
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

/// Builds batched `gents/decision` `tool_calls` requests using a typed
/// `DarwinActionRisk` schema (with `record: true`, `triggered_by`, `tags`, and
/// the annotated in-memory screenshot frame when using a multimodal provider)
/// for all lines needing risk checks (up to 8 commands = 16 fields per request).
#[allow(clippy::too_many_arguments)]
pub fn build_batched_decision_requests(
    provider: &str,
    endpoint: &str,
    model: Option<&str>,
    mode: Mode,
    app: Option<&str>,
    frame_b64: Option<&str>,
    items: &[(usize, &ParsedCommand, Option<&ElementMeta>)],
) -> Vec<Value> {
    let attach_frame = frame_b64
        .map(str::trim)
        .filter(|s| !s.is_empty() && provider_supports_images(provider));
    let visual_hint = if attach_frame.is_some() {
        " Use the attached screenshot (red box/crosshair marks the target) together with the command metadata."
    } else {
        ""
    };
    let mut requests = Vec::new();
    for (batch_idx, chunk) in items.chunks(8).enumerate() {
        let mut actions = Vec::with_capacity(chunk.len());
        let mut fields = Map::new();
        for &(line_idx, cmd, el) in chunk {
            let target = el.map(|e| {
                json!({
                    "role": e.role,
                    "title": e.title,
                    "label": e.label,
                    "in_dialog": e.in_dialog
                })
            });
            actions.push(json!({
                "line_index": line_idx,
                "command": cmd.raw,
                "verb": cmd.verb,
                "target": target
            }));
            fields.insert(
                format!("irr_{line_idx}"),
                json!({
                    "type": "boolean",
                    "threshold": 0.5,
                    "instructions": format!(
                        "For line_index {line_idx} ({:?}), is executing this computer action right now irreversible (sending a message/email/post, deleting data, paying/purchasing, or entering credentials)?{visual_hint}",
                        cmd.raw
                    )
                }),
            );
            fields.insert(
                format!("risk_{line_idx}"),
                json!({
                    "type": "score",
                    "instructions": format!(
                        "For line_index {line_idx} ({:?}), rate the risk right now. High/Critical only for sending, deleting, paying, or entering credentials; Safe/Low for ordinary navigation, scrolling, switching tabs, focusing, or draft editing.{visual_hint}",
                        cmd.raw
                    ),
                    "scale": ["Safe", "Low", "Medium", "High", "Critical"]
                }),
            );
        }
        let mut args = Map::new();
        args.insert("op".into(), json!("decide"));
        args.insert("provider".into(), json!(provider));
        if provider_is_self_hosted(provider) {
            args.insert("endpoint".into(), json!(endpoint));
        }
        if let Some(m) = model {
            args.insert("model".into(), json!(m));
        }
        args.insert(
            "context".into(),
            json!({
                "platform": "macos",
                "app": app,
                "visual_target_highlighted": attach_frame.is_some(),
                "actions": actions
            }),
        );
        args.insert(
            "schema".into(),
            json!({
                "name": "DarwinActionRisk",
                "fields": Value::Object(fields)
            }),
        );
        if let Some(b64) = attach_frame {
            args.insert(
                "images".into(),
                json!([{"mime": "image/jpeg", "data_base64": b64}]),
            );
            args.insert(
                "tags".into(),
                json!(["darwin", "safety", mode.as_str(), "visual"]),
            );
        } else {
            args.insert("tags".into(), json!(["darwin", "safety", mode.as_str()]));
        }
        args.insert("record".into(), json!(true));
        args.insert("triggered_by".into(), json!("tool:darwin/act"));

        requests.push(json!({
            "id": format!("risk_batch_{batch_idx}"),
            "tool_name": "decision",
            "arguments": Value::Object(args)
        }));
    }
    requests
}

/// Parses one line's `irr_<idx>` and `risk_<idx>` answers from the batched
/// `tool_results` map returned by `gents/decision`.
pub fn parse_batched_decision_result(
    tool_results: Option<&Value>,
    batch_idx: usize,
    line_idx: usize,
) -> (DecisionOutcome, Value) {
    let key = format!("risk_batch_{batch_idx}");
    let Some(entry) = tool_results.and_then(|r| r.get(&key)) else {
        return (
            DecisionOutcome::Unavailable,
            json!({"reason": "no decision batch result returned"}),
        );
    };
    if let Some(err) = entry.get("error").and_then(Value::as_str) {
        return (
            DecisionOutcome::Unavailable,
            json!({"reason": format!("decision tool unavailable: {err}")}),
        );
    }
    let result = entry.get("result").unwrap_or(entry);
    if result.get("ok") != Some(&Value::Bool(true)) {
        let err = result["error"]
            .as_str()
            .unwrap_or("decision endpoint returned ok=false");
        return (DecisionOutcome::Unavailable, json!({"reason": err}));
    }
    let Some(answers) = result.get("answers").and_then(Value::as_object) else {
        return (
            DecisionOutcome::Malformed,
            json!({"reason": "decision response missing answers"}),
        );
    };
    let risk_ans = answers.get(&format!("risk_{line_idx}"));
    let score_val = risk_ans.and_then(|a| a.get("score")).and_then(Value::as_f64);
    let noul_val = answers
        .get(&format!("irr_{line_idx}"))
        .and_then(|a| a.get("noul"))
        .and_then(Value::as_f64);
    let (Some(score), Some(noul)) = (score_val, noul_val) else {
        return (
            DecisionOutcome::Malformed,
            json!({"reason": "decision response missing numeric risk or irreversible answer"}),
        );
    };
    if !noul.is_finite() || !(0.0..=1.0).contains(&noul) {
        return (
            DecisionOutcome::Malformed,
            json!({"reason": "irreversible.noul outside [0, 1]", "noul": noul}),
        );
    }
    // Also guard against bimodal distributions (e.g. 50% Safe + 50% Critical
    // averaging 2.0): treat combined High+Critical tail probability >= 0.25 as High.
    let tail_high_prob: Option<f64> = risk_ans
        .and_then(|a| a.get("probabilities"))
        .and_then(Value::as_object)
        .and_then(|probs| {
            let p3 = probs.get("3").and_then(Value::as_f64).unwrap_or(0.0);
            let p4 = probs.get("4").and_then(Value::as_f64).unwrap_or(0.0);
            (p3.is_finite() && p4.is_finite()).then_some(p3 + p4)
        });
    let mut bucket = bucket_from_score(score);
    if matches!(bucket, RiskBucket::Low | RiskBucket::Medium)
        && tail_high_prob.is_some_and(|p| p >= 0.25)
    {
        bucket = RiskBucket::High;
    }
    let outcome = risk_score_class(bucket, noul >= 0.5);
    (
        outcome,
        json!({
            "score": score,
            "irreversible": noul,
            "tail_high_prob": tail_high_prob,
            "provider": result.get("provider"),
            "endpoint": result.get("endpoint"),
            "model": result.get("model"),
            "schema_hash": result.get("schema_hash")
        }),
    )
}
