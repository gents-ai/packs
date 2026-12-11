use serde_json::{json, Value};

const FILE_TOOLS: &[&str] = &["read", "write", "edit", "list_files", "glob", "grep"];

fn has(granted: &[String], name: &str) -> bool {
    granted.iter().any(|tool| tool == name)
}

fn format_granted(granted: &[String]) -> String {
    if granted.is_empty() {
        "(none)".to_owned()
    } else {
        granted.join(", ")
    }
}

fn available_topics(enabled: bool, granted: &[String]) -> Vec<(&'static str, &'static str)> {
    if !enabled {
        return Vec::new();
    }
    let mut topics = vec![(
        "tools",
        "listing, describing and batching tool calls, and their errors",
    )];
    if FILE_TOOLS.iter().any(|tool| has(granted, tool)) {
        topics.push(("files", "reading files as data and writing them"));
    }
    if has(granted, "agent") || has(granted, "process") {
        topics.push(("runs", "starting a run and waiting for its result"));
    }
    if has(granted, "process") {
        topics.push(("background", "running a script in the background"));
    }
    topics
}

fn listing(enabled: bool, granted: &[String]) -> String {
    if !enabled {
        return "Tool calls are disabled on this compute-only script call (`tools`, `listTools`, `searchTools`, and `describeTool` are undefined; no tools are granted). Pass data in `input` and return a JSON value.\n".to_owned();
    }
    let mut out = format!(
        "Call with {{\"help\": \"<topic>\"}} for one of these topics (granted tools: {}):\n",
        format_granted(granted)
    );
    for (name, about) in available_topics(enabled, granted) {
        out.push_str(&format!("- {name}: {about}\n"));
    }
    out
}

fn tools_help(granted: &[String]) -> String {
    let has_config = has(granted, "config");
    let has_db = has(granted, "db");
    let has_sessions = has(granted, "sessions");
    let has_agent = has(granted, "agent");
    let has_process = has(granted, "process");

    let mut out = format!(
        "Granted tools on this request: {}.\n\n\
         Discover granted tools progressively without calling them (synchronous JS functions, available both as globals and on `tools`, e.g. `tools.searchTools(...)` — not async and not top-level tools):\n\
         - `listTools(filter?)`: returns `[{{name, summary, command}}]` (optional substring filter).\n\
         - `searchTools(query, limit?)`: ranked search across names, descriptions and parameters, returning `[{{name, summary, signature, score}}]` (default limit 8).\n\
         - `describeTool(name)`: returns `{{name, summary, signature, example, description, parameters, command}}` (or closest matches with signature and example if unknown).\n\
         - Zero-JS mode: call `script` with `{{\"discover\": \"list\"}}`, `{{\"discover\": \"list <filter>\"}}`, `{{\"discover\": \"search <query>\"}}`, or `{{\"discover\": \"describe <name>\"}}`.\n\
         - `Object.keys(tools)`, `Object.keys(tools.NAME)`, `tools.NAME.description`, `tools.NAME.parameters`, `tools.NAME.signature`, and `tools.NAME.example` also inspect the surface directly. An unknown `tools.NAME`, or `tools` without a tool grant, is `undefined`.\n\
         - Never shadow `tools` (`const tools = ...` throws TDZ ReferenceError); `tools` is bound once per `script` call (return before calling newly granted tools).\n\n\
         Invoke tools with the caller's permissions:\n\
         - Direct call: `await tools.NAME({{...}})` returns parsed JSON where supported.\n",
        format_granted(granted)
    );

    let mut chain_examples = Vec::new();
    if has_config {
        chain_examples.push("`await tools.config.agent.list()`");
    }
    if has_sessions {
        chain_examples.push("`await tools.sessions.transcript(id, {limit: 20})`");
    }
    if has_db {
        chain_examples
            .push("`await tools.db.query.find({collection: \"Order\", fields: [\"_docID\"]})`");
    }

    let lift_note = if has_config {
        "lifting top-level schema keys like `set`, `clear`, and `target_id` on `config`; "
    } else {
        ""
    };
    let example_clause = if chain_examples.is_empty() {
        String::new()
    } else {
        format!(" ({lift_note}e.g. {})", chain_examples.join(", "))
    };
    let hyphen_note = match (has_config, has_db) {
        (true, true) => " Use bracket syntax for hyphenated segments (`tools.config[\"event-source\"].list()`); `config` and `db` also accept camelCase (`tools.config.eventSource.list()`).",
        (true, false) => " Use bracket syntax for hyphenated segments (`tools.config[\"event-source\"].list()`); `config` also accepts camelCase (`tools.config.eventSource.list()`).",
        (false, true) => " Use bracket syntax for hyphenated segments (`tools.db[\"sub-cmd\"]()`); `db` also accepts camelCase.",
        (false, false) => " Use bracket syntax for hyphenated segments (`tools.NAME[\"sub-cmd\"]()`).",
    };
    out.push_str(&format!(
        "- Chained call (for any `{{argv, options}}` command tool): `await tools.NAME.sub1.sub2(arg, {{opt}})` or `await tools.NAME([\"sub1\", \"sub2\"], {{opt}})` builds `{{argv: [\"sub1\", \"sub2\", ...], options: {{opt}}}}`{example_clause}. Leading primitive arrays on chained calls flatten into `argv`.{hyphen_note}\n"
    ));

    let refusal_note = match (has_agent, has_process) {
        (true, true) => " Hook-owned `agent` and `process` refusals resolve as `{ok: false, ...}` instead of throwing; check `.ok` (passing a `{ok: false}` receipt to `wait()` throws an `Error` carrying the refusal message and `next_call`).",
        (true, false) => " Hook-owned `agent` refusals resolve as `{ok: false, ...}` instead of throwing; check `.ok` (passing a `{ok: false}` receipt to `wait()` throws an `Error` carrying the refusal message and `next_call`).",
        (false, true) => " Hook-owned `process` refusals resolve as `{ok: false, ...}` instead of throwing; check `.ok` (passing a `{ok: false}` receipt to `wait()` throws an `Error` carrying the refusal message and `next_call`).",
        (false, false) => "",
    };
    out.push_str(&format!(
        "- A regular tool failure throws an `Error` carrying the tool's message (plus its compact signature and example on argument errors); catch it to recover.{refusal_note}\n\n\
         Calls started before awaiting them (e.g. `Promise.all`) are batched: up to four consecutive calls to read-only tools run together, and every other call (a write, a repeated call, or a call after `sleep`) runs alone, in order.\n"
    ));
    out
}

fn files_help(granted: &[String]) -> String {
    let mut paragraphs = Vec::new();
    if has(granted, "read") {
        paragraphs.push(
            "`(await tools.read({path})).content` is the file's text, so `JSON.parse` and `split('\\n')` work on it. `truncated: true` means the file is longer than one read returns: read it in parts with `start_line` and `end_line`."
                .to_owned(),
        );
    }
    let mut second = Vec::new();
    if has(granted, "write") {
        second.push(
            "Write with `await tools.write({path, content})`; replacing an existing file needs either `expected_content_hash` (the `content_hash` of your read) or `overwrite: true` (not both)."
                .to_owned(),
        );
    }
    if has(granted, "edit") {
        second.push("Use `tools.edit` for targeted edits.".to_owned());
    }
    let search_tools: Vec<String> = ["list_files", "glob", "grep"]
        .iter()
        .filter(|tool| has(granted, tool))
        .map(|tool| format!("`tools.{tool}`"))
        .collect();
    if !search_tools.is_empty() {
        let joined = match search_tools.as_slice() {
            [one] => one.clone(),
            [first, second_tool] => format!("{first} and {second_tool}"),
            many => format!(
                "{}, and {}",
                many[..many.len() - 1].join(", "),
                many[many.len() - 1]
            ),
        };
        second.push(format!("Use {joined} to browse and search files."));
    }
    if has(granted, "write") || has(granted, "edit") {
        second.push(
            "Reading and writing in the script is cheaper than pasting contents into `input`."
                .to_owned(),
        );
    } else {
        second.push(
            "Reading files in the script is cheaper than pasting contents into `input`.".to_owned(),
        );
    }
    if !second.is_empty() {
        paragraphs.push(second.join(" "));
    }
    format!("{}\n", paragraphs.join("\n\n"))
}

fn runs_help(granted: &[String]) -> String {
    let has_agent = has(granted, "agent");
    let has_config = has(granted, "config");
    let has_process = has(granted, "process");

    if has_agent {
        let starters = if has_config {
            "`agent` (`argv: [\"new\", ...]`, `argv: [\"message\", ...]`) and `config` `task run`"
        } else {
            "`agent` (`argv: [\"new\", ...]`, `argv: [\"message\", ...]`)"
        };
        let process_line = if has_process {
            " `await wait(receipt, {timeout_ms})` also works for a `process` (`spawn`) receipt (delegating to `process` `wait`)."
        } else {
            ""
        };
        format!(
            "{starters} return a receipt at once; the run goes on in its own session. `await wait(receipt)` waits for that run to end and returns `{{reply, lifecycle_state, terminal_reason, ...}}`, where `reply` is the run's last message, parsed when it is only JSON: ask a helper to answer in JSON to get data back.\n\n\
             `await wait(receipt, {{timeout_ms}})` gives up after that much waiting (default 60000) and throws an error naming the call that reads the run later; the script's own time limit stops it too. Each check is one `agent` (`read`) call and counts toward the script's tool calls.{process_line}\n"
        )
    } else {
        "`process` (`argv: [\"spawn\", ...]`) returns a receipt at once. `await wait(receipt, {timeout_ms})` delegates to `process` `wait` (default 60000 ms); the script's own time limit stops it too.\n".to_owned()
    }
}

pub fn answer(topic: &str, enabled: bool, granted: &[String]) -> Result<Value, String> {
    let topic = topic.trim();
    let text = match topic {
        "topics" => listing(enabled, granted),
        "tools" => {
            if !enabled {
                "Tool calls are disabled on this compute-only script call (`tools`, `listTools`, `searchTools`, and `describeTool` are undefined; no tools are granted). Pass data in `input` and return a JSON value.".to_owned()
            } else {
                tools_help(granted)
            }
        }
        "files" => {
            if !enabled {
                "Tool calls are disabled on this compute-only script call (`tools` is undefined; no file tools are granted). Pass file contents in `input` instead.".to_owned()
            } else if !FILE_TOOLS.iter().any(|tool| has(granted, tool)) {
                format!(
                    "No file tools are granted on this request (granted tools: {}).",
                    format_granted(granted)
                )
            } else {
                files_help(granted)
            }
        }
        "runs" => {
            if !enabled {
                "Tool calls are disabled on this compute-only script call (`tools` is undefined; no run tools are granted).".to_owned()
            } else if !has(granted, "agent") && !has(granted, "process") {
                format!(
                    "No run-waiting tools are granted on this request (granted tools: {}).",
                    format_granted(granted)
                )
            } else {
                runs_help(granted)
            }
        }
        "background" => {
            if !enabled {
                "Tool calls are disabled on this compute-only script call (`tools` is undefined; background execution is not granted).".to_owned()
            } else if !has(granted, "process") {
                format!(
                    "Background script execution is not granted on this request (granted tools: {}).",
                    format_granted(granted)
                )
            } else {
                include_str!("../help/background.md").to_owned()
            }
        }
        _ => {
            let mut names = vec!["topics"];
            for (name, _) in available_topics(enabled, granted) {
                names.push(name);
            }
            return Err(format!(
                "help topic {topic:?} is not known; use {}",
                names.join(", ")
            ));
        }
    };
    Ok(json!({"help": topic, "text": text}))
}
