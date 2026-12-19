//! Line-command grammar, strict validation, and instant-command translation for `darwin`.
//!
//! Supported command lines (one per line):
//! - `move X Y`
//! - `click X Y [left|right|middle] [xN]`
//! - `double X Y`
//! - `drag X1 Y1 X2 Y2`
//! - `scroll X Y DX DY`
//! - `type "text"`
//! - `press KEY[+KEY]`
//! - `hold KEY | hold mouse [left|right|middle]`
//! - `release KEY | release mouse`
//! - `wait MS`
//! - `open "App or URL"`
//! - `press #N | click #N | type #N "text" | focus #N | select #N`
//! - `paste "text"` (drive: clipboard + cmd+v, clipboard restored)
//! - `click #oN [left|right|middle] [xN]` / `click_text "Leave Server" [..]`
//!   (drive: click an OCR target from `op=observe include_ocr=true`)

use serde_json::{Value, json};

pub const MAX_WAIT_MS: u64 = 10_000;
pub const MAX_TOTAL_WAIT_MS: u64 = 10_000;
pub const MAX_TYPE_CHARS: usize = 2_000;
pub const MAX_OPEN_CHARS: usize = 200;
pub const MAX_ELEMENT_ID: u32 = 100_000;
pub const MAX_LINES_PER_CALL: usize = 32;
pub const MAX_OCR_QUERY_CHARS: usize = 120;
pub const MAX_OCR_ID: u32 = 10_000;

const ALLOWED_KEYS: &[&str] = &[
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "-",
    "=",
    "[",
    "]",
    "\\",
    ";",
    "'",
    ",",
    ".",
    "/",
    "`",
    "return",
    "escape",
    "space",
    "tab",
    "backspace",
    "forwarddelete",
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pageup",
    "pagedown",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerbClass {
    ElementAct,
    PointerAct,
    KeyboardAct,
    OpenApp,
    Wait,
}

impl VerbClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ElementAct => "element_act",
            Self::PointerAct => "pointer_act",
            Self::KeyboardAct => "keyboard_act",
            Self::OpenApp => "open_app",
            Self::Wait => "wait",
        }
    }

    pub fn is_mutating(self) -> bool {
        matches!(
            self,
            Self::ElementAct | Self::PointerAct | Self::KeyboardAct | Self::OpenApp
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    pub raw: String,
    pub verb: String,
    pub class: VerbClass,
    pub element_id: Option<u32>,
    pub text: Option<String>,
    pub key_combo: Option<String>,
    pub wait_ms: u64,
    pub args: Value,
}

impl ParsedCommand {
    pub fn to_worker_json(&self) -> Value {
        json!({
            "raw": self.raw,
            "verb": self.verb,
            "class": self.class.as_str(),
            "element_id": self.element_id,
            "args": self.args,
        })
    }
}

fn strip_line_decoration(line: &str) -> &str {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix("- ").or_else(|| s.strip_prefix("* ")) {
        s = rest.trim();
    }
    if let Some(rest) = s.strip_prefix('`').and_then(|r| r.strip_suffix('`')) {
        s = rest.trim();
    }
    s
}

fn parse_quoted_or_rest(rest: &str) -> Result<String, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err("missing text argument".to_owned());
    }
    if let Some(rest_quoted) = trimmed.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest_quoted.chars();
        let mut closed = false;
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    let Some(esc) = chars.next() else {
                        return Err("unterminated escape in quoted string".to_owned());
                    };
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        other => out.push(other),
                    }
                }
                '"' => {
                    closed = true;
                    break;
                }
                other => out.push(other),
            }
        }
        if !closed {
            return Err("unterminated quoted string".to_owned());
        }
        if !chars.as_str().trim().is_empty() {
            return Err("unexpected trailing tokens after quoted string".to_owned());
        }
        Ok(out)
    } else {
        Ok(trimmed.to_owned())
    }
}

fn parse_element_ref(token: &str) -> Result<u32, String> {
    let digits = token
        .strip_prefix('#')
        .ok_or_else(|| format!("expected #N element reference, got {token:?}"))?;
    let id: u32 = digits
        .parse()
        .map_err(|_| format!("invalid element id {token:?}"))?;
    if id == 0 || id > MAX_ELEMENT_ID {
        return Err(format!("element id #{id} is outside 1..={MAX_ELEMENT_ID}"));
    }
    Ok(id)
}

fn parse_i32(token: &str, name: &str) -> Result<i32, String> {
    token
        .trim_end_matches(',')
        .parse::<i32>()
        .map_err(|_| format!("invalid integer for {name}: {token:?}"))
}

fn parse_coords(tokens: &[&str], count: usize) -> Result<Vec<i32>, String> {
    if tokens.len() < count {
        return Err(format!("expected {count} integer coordinates"));
    }
    let mut vals = Vec::with_capacity(count);
    for (idx, tok) in tokens.iter().take(count).enumerate() {
        vals.push(parse_i32(tok, &format!("coord[{idx}]"))?);
    }
    Ok(vals)
}

/// Normalizes and canonicalizes a key combo: modifiers are deduplicated and
/// sorted in fixed order (`cmd`, `ctrl`, `opt`, `shift`), followed by one
/// mapped key from `ALLOWED_KEYS`.
pub fn normalize_key_combo(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("missing key name".to_owned());
    }
    let mut has_cmd = false;
    let mut has_ctrl = false;
    let mut has_opt = false;
    let mut has_shift = false;
    let mut main_key: Option<String> = None;

    for piece in trimmed.split('+') {
        let p = piece.trim().to_ascii_lowercase();
        match p.as_str() {
            "command" | "super" | "meta" | "cmd" => {
                if has_cmd {
                    return Err("duplicate modifier `cmd`".to_owned());
                }
                has_cmd = true;
            }
            "control" | "ctrl" => {
                if has_ctrl {
                    return Err("duplicate modifier `ctrl`".to_owned());
                }
                has_ctrl = true;
            }
            "option" | "alt" | "opt" => {
                if has_opt {
                    return Err("duplicate modifier `opt`".to_owned());
                }
                has_opt = true;
            }
            "shift" => {
                if has_shift {
                    return Err("duplicate modifier `shift`".to_owned());
                }
                has_shift = true;
            }
            other => {
                let norm = match other {
                    "enter" | "return" => "return",
                    "esc" | "escape" => "escape",
                    "space" | "spacebar" => "space",
                    "backspace" | "delete" => "backspace",
                    "forwarddelete" | "del" => "forwarddelete",
                    k => k,
                };
                if !ALLOWED_KEYS.contains(&norm) {
                    return Err(format!("unsupported key token {piece:?}"));
                }
                if main_key.is_some() {
                    return Err(format!("multiple non-modifier keys in combo {raw:?}"));
                }
                main_key = Some(norm.to_owned());
            }
        }
    }

    let Some(key) = main_key else {
        return Err(format!("key combo {raw:?} requires a non-modifier key"));
    };
    let mut parts = Vec::with_capacity(5);
    if has_cmd {
        parts.push("cmd");
    }
    if has_ctrl {
        parts.push("ctrl");
    }
    if has_opt {
        parts.push("opt");
    }
    if has_shift {
        parts.push("shift");
    }
    parts.push(key.as_str());
    Ok(parts.join("+"))
}

/// Validates an `open` target: allows safe app names (no leading `-`, no path
/// separators or `~`) or `http(s)://` URLs. Refuses filesystem paths, flag
/// injection, and `file:`/`javascript:`/`data:`/`mailto:` abuse.
pub fn validate_open_target(target: &str) -> Result<(), String> {
    let t = target.trim();
    if t.is_empty() || t.len() > MAX_OPEN_CHARS {
        return Err(format!("open target must be 1..={MAX_OPEN_CHARS} chars"));
    }
    if t.chars().any(|c| c.is_control()) {
        return Err("open target cannot contain control characters".to_owned());
    }
    if t.starts_with('-') {
        return Err(format!("open target cannot start with '-': {t:?}"));
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        let rest = if lower.starts_with("https://") {
            &t[8..]
        } else {
            &t[7..]
        };
        if rest.is_empty() || rest.starts_with('/') || rest.chars().any(char::is_whitespace) {
            return Err(format!("invalid open URL: {t:?}"));
        }
        return Ok(());
    }
    if lower.contains(':') {
        return Err(format!(
            "open only allows app names or http(s):// URLs (got {t:?})"
        ));
    }
    if t.contains('/') || t.contains('\\') || t.starts_with('~') || t.contains("..") {
        return Err(format!(
            "open refuses filesystem paths; pass an installed app name or http(s):// URL (got {t:?})"
        ));
    }
    Ok(())
}

/// Parses a leading quoted string and returns `(text, remainder)`.
fn parse_quoted_prefix(rest: &str) -> Result<(String, &str), String> {
    let trimmed = rest.trim_start();
    let Some(body) = trimmed.strip_prefix('"') else {
        return Err("expected a quoted string".to_owned());
    };
    let mut out = String::new();
    let mut iter = body.char_indices();
    while let Some((i, c)) = iter.next() {
        match c {
            '\\' => {
                let Some((_, esc)) = iter.next() else {
                    return Err("unterminated escape in quoted string".to_owned());
                };
                out.push(match esc {
                    'n' => '\n',
                    't' => '\t',
                    other => other,
                });
            }
            '"' => return Ok((out, &body[i + 1..])),
            other => out.push(other),
        }
    }
    Err("unterminated quoted string".to_owned())
}

/// Parses `#oN` OCR target references from `op=observe include_ocr=true`.
pub fn parse_ocr_ref(token: &str) -> Option<Result<u32, String>> {
    let digits = token
        .strip_prefix("#o")
        .or_else(|| token.strip_prefix("#O"))?;
    Some(match digits.parse::<u32>() {
        Ok(id) if (1..=MAX_OCR_ID).contains(&id) => Ok(id),
        _ => Err(format!(
            "invalid OCR reference {token:?}; expected #o1..#o{MAX_OCR_ID}"
        )),
    })
}

fn parse_click_options(tokens: &[&str]) -> Result<(&'static str, u32), String> {
    let mut button = "left";
    let mut count: u32 = 1;
    for tok in tokens {
        match tok.to_ascii_lowercase().as_str() {
            "left" => button = "left",
            "right" => button = "right",
            "middle" => button = "middle",
            t if t.starts_with('x') => {
                let n: u32 = t[1..]
                    .parse()
                    .map_err(|_| format!("invalid click count {tok:?}"))?;
                if !(1..=3).contains(&n) {
                    return Err("click count must be x1..x3".to_owned());
                }
                count = n;
            }
            other => return Err(format!("unexpected click option {other:?}")),
        }
    }
    Ok((button, count))
}

fn parse_label_element_command(
    cleaned: &str,
    verb: &str,
    rest: &str,
) -> Result<ParsedCommand, String> {
    let (query, remainder) = parse_quoted_prefix(rest)
        .map_err(|e| format!("{verb} label target needs a quoted string: {e}"))?;
    let query = query.trim().to_owned();
    if query.is_empty() || query.chars().count() > MAX_OCR_QUERY_CHARS {
        return Err(format!(
            "label target must be 1..={MAX_OCR_QUERY_CHARS} characters"
        ));
    }
    if query.chars().any(char::is_control) {
        return Err("label target cannot contain control characters".to_owned());
    }
    let mut role: Option<String> = None;
    for tok in remainder.split_whitespace() {
        if let Some(r) = tok.strip_prefix("role=") {
            if role.is_some() {
                return Err("duplicate role= option".to_owned());
            }
            if r.is_empty()
                || r.len() > 48
                || !r.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(format!("invalid role filter {r:?}"));
            }
            role = Some(r.to_owned());
        } else {
            return Err(format!("unexpected token {tok:?} after label target"));
        }
    }
    let mut args = json!({"label_query": query});
    if let Some(r) = role {
        args["role"] = json!(r);
    }
    Ok(ParsedCommand {
        raw: cleaned.to_owned(),
        verb: verb.to_owned(),
        class: VerbClass::ElementAct,
        element_id: None,
        text: None,
        key_combo: None,
        wait_ms: 0,
        args,
    })
}

fn ocr_click_command(raw: &str, target: Value, button: &str, count: u32) -> ParsedCommand {
    let mut args = target;
    args["button"] = json!(button);
    args["count"] = json!(count);
    ParsedCommand {
        raw: raw.to_owned(),
        verb: "ocr_click".into(),
        class: VerbClass::PointerAct,
        element_id: None,
        text: None,
        key_combo: None,
        wait_ms: 0,
        args,
    }
}

pub fn parse_command_line(line: &str) -> Result<ParsedCommand, String> {
    let cleaned = strip_line_decoration(line);
    if cleaned.is_empty() {
        return Err("command line is empty".to_owned());
    }
    let mut split = cleaned.splitn(2, char::is_whitespace);
    let raw_verb = split.next().unwrap_or("").to_ascii_lowercase();
    let rest = split.next().unwrap_or("").trim();

    let verb = match raw_verb.as_str() {
        "doubleclick" | "double_click" | "dblclick" => "double",
        "mouse_move" | "hover" => "move",
        "key" | "hotkey" | "keypress" => "press",
        "sleep" => "wait",
        "write" => "type",
        "clicktext" | "click-text" | "tap_text" => "click_text",
        other => other,
    };

    match verb {
        "move" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            let c = parse_coords(&toks, 2)?;
            if toks.len() != 2 {
                return Err("move takes exactly X Y".to_owned());
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "move".into(),
                class: VerbClass::PointerAct,
                element_id: None,
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"x": c[0], "y": c[1]}),
            })
        }
        "click" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if let Some(ocr) = toks.first().and_then(|t| parse_ocr_ref(t)) {
                let id = ocr?;
                let (button, count) = parse_click_options(&toks[1..])?;
                return Ok(ocr_click_command(
                    cleaned,
                    json!({"ocr_id": id}),
                    button,
                    count,
                ));
            }
            if toks.first().is_some_and(|t| t.starts_with('#')) {
                if toks.len() != 1 {
                    return Err("click #N takes only the element reference".to_owned());
                }
                let id = parse_element_ref(toks[0])?;
                return Ok(ParsedCommand {
                    raw: cleaned.to_owned(),
                    verb: "el_press".into(),
                    class: VerbClass::ElementAct,
                    element_id: Some(id),
                    text: None,
                    key_combo: None,
                    wait_ms: 0,
                    args: json!({"element_id": id}),
                });
            }
            let c = parse_coords(&toks, 2)?;
            let mut button = "left";
            let mut count: u32 = 1;
            for tok in &toks[2..] {
                match tok.to_ascii_lowercase().as_str() {
                    "left" => button = "left",
                    "right" => button = "right",
                    "middle" => button = "middle",
                    t if t.starts_with('x') => {
                        let n: u32 = t[1..]
                            .parse()
                            .map_err(|_| format!("invalid click count {tok:?}"))?;
                        if !(1..=3).contains(&n) {
                            return Err("click count must be x1..x3".to_owned());
                        }
                        count = n;
                    }
                    other => return Err(format!("unexpected click option {other:?}")),
                }
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "click".into(),
                class: VerbClass::PointerAct,
                element_id: None,
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"x": c[0], "y": c[1], "button": button, "count": count}),
            })
        }
        "double" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            let c = parse_coords(&toks, 2)?;
            if toks.len() != 2 {
                return Err("double takes exactly X Y".to_owned());
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "click".into(),
                class: VerbClass::PointerAct,
                element_id: None,
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"x": c[0], "y": c[1], "button": "left", "count": 2}),
            })
        }
        "drag" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            let c = parse_coords(&toks, 4)?;
            if toks.len() != 4 {
                return Err("drag takes exactly X1 Y1 X2 Y2".to_owned());
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "drag".into(),
                class: VerbClass::PointerAct,
                element_id: None,
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"x1": c[0], "y1": c[1], "x2": c[2], "y2": c[3]}),
            })
        }
        "scroll" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            let c = parse_coords(&toks, 4)?;
            if toks.len() != 4 {
                return Err("scroll takes exactly X Y DX DY".to_owned());
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "scroll".into(),
                class: VerbClass::PointerAct,
                element_id: None,
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"x": c[0], "y": c[1], "dx": c[2], "dy": c[3]}),
            })
        }
        "type" => {
            if rest.starts_with('#') {
                let mut parts = rest.splitn(2, char::is_whitespace);
                let id = parse_element_ref(parts.next().unwrap_or(""))?;
                let text = parse_quoted_or_rest(parts.next().unwrap_or(""))?;
                if text.chars().count() > MAX_TYPE_CHARS {
                    return Err(format!("type text exceeds {MAX_TYPE_CHARS} characters"));
                }
                return Ok(ParsedCommand {
                    raw: cleaned.to_owned(),
                    verb: "el_type".into(),
                    class: VerbClass::ElementAct,
                    element_id: Some(id),
                    text: Some(text.clone()),
                    key_combo: None,
                    wait_ms: 0,
                    args: json!({"element_id": id, "text": text}),
                });
            }
            let text = parse_quoted_or_rest(rest)?;
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!("type text exceeds {MAX_TYPE_CHARS} characters"));
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "type".into(),
                class: VerbClass::KeyboardAct,
                element_id: None,
                text: Some(text.clone()),
                key_combo: None,
                wait_ms: 0,
                args: json!({"text": text}),
            })
        }
        "press" => {
            if rest.starts_with('#') {
                let toks: Vec<&str> = rest.split_whitespace().collect();
                if toks.len() != 1 {
                    return Err("press #N takes only the element reference".to_owned());
                }
                let id = parse_element_ref(toks[0])?;
                return Ok(ParsedCommand {
                    raw: cleaned.to_owned(),
                    verb: "el_press".into(),
                    class: VerbClass::ElementAct,
                    element_id: Some(id),
                    text: None,
                    key_combo: None,
                    wait_ms: 0,
                    args: json!({"element_id": id}),
                });
            }
            if rest.starts_with('"') {
                return parse_label_element_command(cleaned, "el_press", rest);
            }
            let combo = normalize_key_combo(rest)?;
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "press".into(),
                class: VerbClass::KeyboardAct,
                element_id: None,
                text: None,
                key_combo: Some(combo.clone()),
                wait_ms: 0,
                args: json!({"key": combo}),
            })
        }
        "press_label" => parse_label_element_command(cleaned, "el_press", rest),
        "click_text" | "click_ocr" => {
            let (query, remainder) = parse_quoted_prefix(rest)
                .map_err(|e| format!("click_text needs a quoted target text: {e}"))?;
            let query = query.trim().to_owned();
            if query.is_empty() || query.chars().count() > MAX_OCR_QUERY_CHARS {
                return Err(format!(
                    "click_text target must be 1..={MAX_OCR_QUERY_CHARS} characters"
                ));
            }
            if query.chars().any(char::is_control) {
                return Err("click_text target cannot contain control characters".to_owned());
            }
            let toks: Vec<&str> = remainder.split_whitespace().collect();
            let (button, count) = parse_click_options(&toks)?;
            Ok(ocr_click_command(
                cleaned,
                json!({"query": query}),
                button,
                count,
            ))
        }
        "select" => {
            if rest.starts_with('"') {
                return parse_label_element_command(cleaned, "el_select", rest);
            }
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.len() != 1 {
                return Err("select takes #N or \"label\"".to_owned());
            }
            let id = parse_element_ref(toks[0])?;
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "el_select".into(),
                class: VerbClass::ElementAct,
                element_id: Some(id),
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"element_id": id}),
            })
        }
        "paste" => {
            let text = parse_quoted_or_rest(rest)?;
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!("paste text exceeds {MAX_TYPE_CHARS} characters"));
            }
            // Same `type` verb so hard-deny, batch hard-deny, and multiline
            // confirmation apply unchanged; only the delivery method differs.
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "type".into(),
                class: VerbClass::KeyboardAct,
                element_id: None,
                text: Some(text.clone()),
                key_combo: None,
                wait_ms: 0,
                args: json!({"text": text, "method": "paste"}),
            })
        }
        "focus" => {
            if rest.starts_with('"') {
                return parse_label_element_command(cleaned, "el_focus", rest);
            }
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.len() != 1 {
                return Err("focus takes #N or \"label\"".to_owned());
            }
            let id = parse_element_ref(toks[0])?;
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "el_focus".into(),
                class: VerbClass::ElementAct,
                element_id: Some(id),
                text: None,
                key_combo: None,
                wait_ms: 0,
                args: json!({"element_id": id}),
            })
        }
        "hold" | "release" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.is_empty() {
                return Err(format!("{verb} requires a key or `mouse`"));
            }
            if toks[0].eq_ignore_ascii_case("mouse") {
                if toks.len() > 2 {
                    return Err(format!("{verb} mouse accepts at most one button name"));
                }
                let button = match toks.get(1).map(|s| s.to_ascii_lowercase()) {
                    None => "left",
                    Some(b) if b == "left" => "left",
                    Some(b) if b == "right" => "right",
                    Some(b) if b == "middle" => "middle",
                    Some(other) => return Err(format!("invalid mouse button {other:?}")),
                };
                return Ok(ParsedCommand {
                    raw: cleaned.to_owned(),
                    verb: format!("{verb}_mouse"),
                    class: VerbClass::PointerAct,
                    element_id: None,
                    text: None,
                    key_combo: None,
                    wait_ms: 0,
                    args: json!({"button": button}),
                });
            }
            let key = normalize_key_combo(rest)?;
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: verb.into(),
                class: VerbClass::KeyboardAct,
                element_id: None,
                text: None,
                key_combo: Some(key.clone()),
                wait_ms: 0,
                args: json!({"key": key}),
            })
        }
        "wait" => {
            let ms: u64 = rest
                .parse()
                .map_err(|_| format!("wait expects integer milliseconds, got {rest:?}"))?;
            if ms > MAX_WAIT_MS {
                return Err(format!("wait exceeds maximum {MAX_WAIT_MS} ms"));
            }
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "wait".into(),
                class: VerbClass::Wait,
                element_id: None,
                text: None,
                key_combo: None,
                wait_ms: ms,
                args: json!({"ms": ms}),
            })
        }
        "open" => {
            let target = parse_quoted_or_rest(rest)?;
            validate_open_target(&target)?;
            Ok(ParsedCommand {
                raw: cleaned.to_owned(),
                verb: "open".into(),
                class: VerbClass::OpenApp,
                element_id: None,
                text: Some(target.clone()),
                key_combo: None,
                wait_ms: 0,
                args: json!({"target": target}),
            })
        }
        _ => Err(format!("unknown command verb {raw_verb:?}")),
    }
}

/// Translates short natural phrases into command lines without a planner LLM.
pub fn parse_instant(phrase: &str, center_x: i32, center_y: i32) -> Option<Vec<String>> {
    let raw_trimmed = phrase.trim();
    if raw_trimmed.is_empty() {
        return None;
    }

    // Preserve exact punctuation for `type ...` and `open http(s)://...`.
    if let Some(rest) = raw_trimmed
        .strip_prefix("type ")
        .or_else(|| raw_trimmed.strip_prefix("Type "))
    {
        let body = rest.trim();
        if !body.is_empty() {
            let unquoted = if body.starts_with('"') && body.ends_with('"') && body.len() >= 2 {
                &body[1..body.len() - 1]
            } else {
                body
            };
            let escaped = unquoted.replace('\\', "\\\\").replace('"', "\\\"");
            return Some(vec![format!("type \"{escaped}\"")]);
        }
    }

    if let Some(rest) = raw_trimmed
        .strip_prefix("open ")
        .or_else(|| raw_trimmed.strip_prefix("Open "))
    {
        let trimmed_rest = rest.trim();
        let target = if trimmed_rest.to_ascii_lowercase().starts_with("http://")
            || trimmed_rest.to_ascii_lowercase().starts_with("https://")
        {
            trimmed_rest
        } else {
            let no_punct = trimmed_rest.trim_end_matches(['.', '!', '?']).trim();
            let no_the = no_punct
                .strip_prefix("the ")
                .or_else(|| no_punct.strip_prefix("The "))
                .unwrap_or(no_punct);
            no_the.strip_suffix(" folder").unwrap_or(no_the).trim()
        };
        if !target.is_empty() && validate_open_target(target).is_ok() {
            let escaped = target.replace('\\', "\\\\").replace('"', "\\\"");
            return Some(vec![format!("open \"{escaped}\"")]);
        }
    }

    let trimmed = raw_trimmed.trim_end_matches(['.', '!', '?']).trim();
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "next tab" => return Some(vec!["press ctrl+tab".into()]),
        "previous tab" | "prev tab" => return Some(vec!["press ctrl+shift+tab".into()]),
        "zoom in" => return Some(vec!["press cmd+=".into()]),
        "zoom out" => return Some(vec!["press cmd+-".into()]),
        "scroll down" => return Some(vec![format!("scroll {center_x} {center_y} 0 -5")]),
        "scroll down a bit" => return Some(vec![format!("scroll {center_x} {center_y} 0 -2")]),
        "scroll up" => return Some(vec![format!("scroll {center_x} {center_y} 0 5")]),
        "scroll up a bit" => return Some(vec![format!("scroll {center_x} {center_y} 0 2")]),
        "click" => return Some(vec![format!("click {center_x} {center_y} left")]),
        "double click" => return Some(vec![format!("double {center_x} {center_y}")]),
        "right click" => return Some(vec![format!("click {center_x} {center_y} right")]),
        _ => {}
    }
    if let Some(rest) = lower.strip_prefix("scroll down ")
        && let Ok(n) = rest.trim().parse::<i32>()
    {
        let amount = n.clamp(1, 50);
        return Some(vec![format!("scroll {center_x} {center_y} 0 -{}", amount)]);
    }
    if let Some(rest) = lower.strip_prefix("scroll up ")
        && let Ok(n) = rest.trim().parse::<i32>()
    {
        let amount = n.clamp(1, 50);
        return Some(vec![format!("scroll {center_x} {center_y} 0 {}", amount)]);
    }
    if let Some(rest) = trimmed
        .strip_prefix("press ")
        .or_else(|| trimmed.strip_prefix("Press "))
        && let Ok(combo) = normalize_key_combo(rest)
    {
        return Some(vec![format!("press {combo}")]);
    }
    None
}
