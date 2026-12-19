use serde_json::{Value, json};

use crate::DEFAULT_DECISION_PROVIDER;

pub fn help_response(topic: &str) -> Result<Value, String> {
    let content = match topic {
        "overview" => json!({
            "summary": "macOS screen observation, Accessibility (AXUIElement) background control, and safety-gated desktop execution.",
            "ops": ["help", "doctor", "apps", "observe", "act", "instant", "decide", "stop"],
            "modes": ["dry_run (default)", "background (AX elements + open, pointer stays put)", "drive (real mouse/keyboard, requires allow_drive=true)"],
            "workflow": [
                "1. Call op=doctor to check Screen Recording and Accessibility permissions.",
                "2. Call op=observe (optionally with target_app and private_mode=true) to get the latest JPEG frame and #N accessibility elements.",
                "3. Call op=act with command lines (e.g. `type #3 \"hello\"`, `press #4`, `press \"#general\"`) in mode=dry_run or mode=background. Element metadata is fetched authoritatively from the worker, never trusted from the caller.",
                "4. Use op=decide to ask gents/decision (or the optional vision slot) about screen state, risk, or target disambiguation."
            ]
        }),
        "commands" => json!({
            "element_commands": [
                "press #N / press \"label\" [role=AXRole] — invoke AXPress on element #N or a live-resolved label (works in background mode)",
                "type #N \"text\" — set/insert text on element #N (works in background mode)",
                "focus #N / focus \"label\" — focus element #N or a live-resolved label (works in background mode)",
                "select #N / select \"label\" — select a row/cell/list item (works in background mode)"
            ],
            "element_notes": "`press #N` falls back to `AXPick`, then selecting the element or its enclosing row when the target rejects `AXPress` (e.g. Finder sidebar labels). Elements report `value` (non-secure text-field content or control state) and `actions`.",
            "ocr_commands": [
                "click #oN [left|right|middle] [xN] — drive mode: click OCR item #oN from op=observe include_ocr=true (`ocr_items`)",
                "click_text \"Leave Server\" [left|right|middle] [xN] — drive mode: click the single on-screen OCR text matching exactly (else one whole-word occurrence); ambiguous or missing matches fail closed with status=ambiguous_target/unresolved_target"
            ],
            "pointer_and_keyboard_commands": [
                "move X Y | click X Y [left|right|middle] [xN] | double X Y",
                "drag X1 Y1 X2 Y2 | scroll X Y DX DY",
                "type \"text\" (real keycodes for the current keyboard layout, unicode fallback per character) | paste \"text\" (clipboard + cmd+v, previous clipboard restored)",
                "press KEY[+KEY] | hold KEY | release KEY | wait MS"
            ],
            "app_commands": [
                "open \"App Name\" | open \"https://example.com\""
            ],
            "instant_phrases": [
                "scroll down [N], scroll up [N], next tab, previous tab, zoom in, zoom out, open Safari, press cmd+t, click, double click, right click, type <text>"
            ]
        }),
        "modes" => json!({
            "dry_run": "Default mode. Parses, validates, and runs the full safety gate + decision risk check, and returns what would happen without injecting any OS event.",
            "background": "Acts inside the target app through macOS Accessibility (press/type/focus #N) and `open` while your cursor stays untouched. Refuses raw pointer/keyboard events.",
            "drive": "Injects real Quartz mouse and keyboard events. Refused unless `allow_drive: true` is explicitly passed. Automatically brings the target (target_app/target_pid, else the app frontmost at batch start) to the front and pins input to it: before every input event the worker checks the frontmost app (re-activating once per batch, else aborting with error_code=focus_lost) and refuses pointer events whose point lands on another app's window (pointer_target_mismatch). After `open \"App\"` the pin moves to that app.",
            "spaces": "Windows on other macOS Spaces are listed with on_current_space=false/state=off_space and can be read through Accessibility, but their pixels cannot be captured (error_code=window_off_space). Pass `bring_to_front: true` (observe/act/decide) to activate the target and switch to its Space, and `restore_focus: true` to re-activate the previously frontmost app afterwards. Background `open` stays behind (`open -g`) unless bring_to_front=true."
        }),
        "safety" => json!({
            "layers": [
                "1. Authoritative worker inspect: `#N` element roles, titles, dialog flags, and password flags are queried directly from the Swift worker and re-verified against live AX state right before acting.",
                "2. Hard deny: shell pipes (`curl ... | sh`), `sudo`, `osascript -e`, destructive `rm -rf /`, `dd if=`, fork bombs (checked per-line AND concatenated across typed lines) — never overridden by confirmed=true.",
                "3. Always confirm: canonicalized quit/close/delete/send shortcuts (`cmd+q`, `cmd+shift+q`, `cmd+w`, `cmd+backspace`, `cmd+return`), typed text with control chars/newlines, password/secure fields.",
                "4. AX element name floor: targets containing risky stems (send, delete, pay, submit, password, etc.) always require confirmation; only pure back-out buttons without risky stems are exempt.",
                "5. Fast path: benign single-line search typing and non-mutating navigation (`scroll`, `move`, `focus`, and non-dialog `AXTab`/`AXRadioButton`/`AXRow`/`AXOutlineRow`/`AXTreeItem`/`AXDisclosureTriangle`/in-app `AXLink` presses) clear immediately.",
                "5b. OCR clicks (`click #oN`, `click_text`): the worker resolves the text against its cached OCR table (ambiguous/missing/low-confidence fail closed), the clicked text goes through the same irreversible-stem floor as AX names (e.g. `Leave Server` needs confirmation), the confirm digest binds the resolved text and box, and the worker re-OCRs the box right before clicking.",
                "6. Batched decision model (`gents/decision` /v1/systemone): scores remaining mutating actions on risk (0..4) and irreversibility; fails closed on malformed or unavailable answers."
            ],
            "confirming": "When a call returns status=needs_confirmation, review the flagged lines and re-call with `confirmed: true` and the matching `confirm_digest` only after operator approval."
        }),
        "decision" => json!({
            "dependency": "gents/decision",
            "default_provider": DEFAULT_DECISION_PROVIDER,
            "default_model": "vllm-sr/d3-mini",
            "wiring": "Grant BOTH `{\"plugin\": \"gents/darwin\", \"tool_calls\": true}` AND `{\"plugin\": \"gents/decision\"}` in the calling agent's Tools document.",
            "provider_field": "decision_provider (`d3_mini` default, `systemone`, `nemotron`, `typesafe`, `openrouter`, `openai`, `google`)",
            "endpoint_field": "decision_endpoint (for self-hosted providers: `local` or explicit `http://127.0.0.1:<GENTS_DECISION_PORT>`)",
            "persistence": "All op=act risk checks use the typed DarwinActionRisk schema with record=true, triggered_by=tool:darwin/act, and tags=[darwin, safety, <mode>]."
        }),
        "setup" => json!({
            "platform": "macOS 14+ with Command Line Tools (`/usr/bin/swift`)",
            "permissions": [
                "System Settings > Privacy & Security > Screen Recording (for op=observe frames)",
                "System Settings > Privacy & Security > Accessibility (for AX tree, background actions, and drive input)"
            ],
            "install": [
                "gents config pack install ./packs/experimental/darwin --home <home> --grant-authority",
                "Optional custom worker port: GENTS_DARWIN_WORKER_PORT=18775",
                "Optional local decision server port: GENTS_DECISION_PORT=8000 (then pass decision_endpoint=http://127.0.0.1:<port>)"
            ]
        }),
        other => {
            return Err(format!(
                "unknown help topic {other:?}; use overview, commands, modes, safety, decision or setup"
            ));
        }
    };
    Ok(json!({
        "ok": true,
        "op": "help",
        "topic": topic,
        "help": content
    }))
}
