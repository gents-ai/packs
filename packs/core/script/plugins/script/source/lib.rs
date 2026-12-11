use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rquickjs::promise::PromiseState;
use rquickjs::{Context, Function, Promise, Runtime};
use serde_json::{json, Value};

mod discover;
mod help;

#[cfg(test)]
mod conformance_tests;
#[cfg(test)]
mod tests;

/// Why a host call returned no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The invocation ended (cancelled, interrupted, timed out or expired).
    Stopped,
    Failed(String),
}

/// How the guest reads the return code of the `host_call` import
/// (`Packs.Script.hostCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCode {
    /// The invocation has stopped: the script is cancelled.
    Stopped,
    /// The request passed the host's size limit: only this call fails.
    TooLarge,
    /// Another refusal of this one call.
    Refused,
    /// The byte length of the answer to read.
    Answer(usize),
}

/// The host answers -2 only when the invocation has stopped; its other
/// negative codes refuse this one request.
pub fn host_code(code: i32) -> HostCode {
    match code {
        -2 => HostCode::Stopped,
        -4 => HostCode::TooLarge,
        code => usize::try_from(code).map_or(HostCode::Refused, HostCode::Answer),
    }
}

pub const CANCELLED: &str = "script cancelled: the host stopped this invocation";

/// QuickJS runs its interrupt handler once per 10,000 backward jumps and
/// calls. Every this many handler runs the guest asks the host whether the
/// invocation still stands: the host can stop a guest only inside a host
/// call, so a script that never makes one would otherwise run to its
/// wall-clock limit after a cancel. A probe costs about a millisecond on the
/// host (a zero sleep waits for its timer), so a tight loop probes about
/// every 70 ms and spends about 2% of its time doing so.
pub const PROBE_EVERY: u32 = 512;

const PROBE: &str = r#"{"sleep_ms":0}"#;

/// Console lines come back beside the result, so past this many characters a
/// line is counted instead of kept: printing cannot push the result over the
/// plugin's output limit.
pub const CONSOLE_CHARS: usize = 64 * 1024;

pub(crate) const UNKNOWN_TOOL_HINT: &str = "If this was a tools.NAME call, NAME is not on this request's tool surface; use listTools(), searchTools(query), or Object.keys(tools) to see available tools.";
const TOOLS_TDZ_HINT: &str = "Hint: 'tools' is already a pre-bound global inside script; do not redeclare it (e.g. `const tools = ...` shadows the global and triggers a TDZ ReferenceError). Use another variable name like `const res = await tools....`.";

fn require_unavailable_hint(enabled: bool, granted: &[String]) -> String {
    if !enabled {
        return "Hint: Node's require()/fs are unavailable in the script sandbox, and tool calls are disabled on this compute-only request (tools is undefined). Pass data in input instead.".to_owned();
    }
    let has = |name: &str| granted.iter().any(|tool| tool == name);
    let mut primary = Vec::new();
    if has("read") {
        primary.push("await tools.read({path: ...})");
    }
    if has("write") {
        primary.push("tools.write(...)");
    }
    if has("list_files") {
        primary.push("tools.list_files({})");
    }
    if !primary.is_empty() {
        return format!(
            "Hint: Node's require()/fs are unavailable in the script sandbox; use {}.",
            join_or(&primary)
        );
    }
    let secondary: Vec<String> = ["edit", "glob", "grep"]
        .iter()
        .filter(|tool| has(tool))
        .map(|tool| format!("tools.{tool}(...)"))
        .collect();
    if !secondary.is_empty() {
        let refs: Vec<&str> = secondary.iter().map(String::as_str).collect();
        return format!(
            "Hint: Node's require()/fs are unavailable in the script sandbox; use {}.",
            join_or(&refs)
        );
    }
    if granted.is_empty() {
        "Hint: Node's require()/fs are unavailable in the script sandbox, and no tools are granted on this request.".to_owned()
    } else {
        format!(
            "Hint: Node's require()/fs are unavailable in the script sandbox, and no file tools are granted on this request (granted tools: {}).",
            granted.join(", ")
        )
    }
}

fn join_or(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first, second] => format!("{first} or {second}"),
        many => format!(
            "{}, or {}",
            many[..many.len() - 1].join(", "),
            many[many.len() - 1]
        ),
    }
}

const API: &str = r#"
const __failed = answer => Object.prototype.hasOwnProperty.call(answer, 'error');
const __ask = request => JSON.parse(__gents_host(JSON.stringify(request)));
const __discover = request => {
    const answer = JSON.parse(__gents_discover(JSON.stringify(request)));
    if (Object.prototype.hasOwnProperty.call(answer, 'protocol')) {
        const error = new Error(answer.protocol);
        error.name = 'ScriptHostProtocolMismatch';
        throw error;
    }
    if (Object.prototype.hasOwnProperty.call(answer, 'error')) {
        throw new Error(answer.error);
    }
    return answer.ok;
};
const __protocol = (operation, answer) => {
    const error = new Error(`ScriptHostProtocolMismatch: ${operation}: ${JSON.stringify(answer)}. Update the host or install the script pack version matching it.`);
    error.name = 'ScriptHostProtocolMismatch';
    return error;
};
const __enrichToolError = (toolName, message) => {
    if (typeof toolName !== 'string') return message;
    try {
        return __discover({op: 'enrich_error', name: toolName, error: message});
    } catch {
        return message;
    }
};
const __queue = [];
const invoke = request => new Promise((resolve, reject) => { __queue.push({request, resolve, reject}); });
Object.defineProperty(globalThis, '__gents_flush', {value: () => {
    if (__queue.length === 0) return false;
    const waiting = __queue.splice(0);
    const settle = (call, answer) => {
        if (__failed(answer)) {
            const message = __enrichToolError(call.request?.tool_name, String(answer.error));
            call.reject(new Error(message));
        } else {
            call.resolve(answer.result);
        }
    };
    if (waiting.length === 1) {
        settle(waiting[0], __ask(waiting[0].request));
        return true;
    }
    const answer = __ask({batch: waiting.map(call => call.request)});
    if (__failed(answer) && !String(answer.error).startsWith('expected {tool_name, arguments} or {sleep_ms}')) {
        waiting.forEach(call => call.reject(new Error(answer.error)));
    } else if (!Array.isArray(answer.results) || answer.results.length !== waiting.length) {
        const error = __protocol('batch needs one result per member', answer);
        waiting.forEach(call => call.reject(error));
    } else {
        waiting.forEach((call, index) => settle(call, answer.results[index]));
    }
    return true;
}});
const __printed = {lines: [], room: __console_chars, omitted: 0};
const __shown = value => {
    if (typeof value === 'string') return value;
    if (value instanceof Error) return `${value.name}: ${value.message}`;
    try { return JSON.stringify(value) ?? String(value); } catch { return String(value); }
};
const __print = (...values) => {
    const line = values.map(__shown).join(' ');
    if (__printed.omitted > 0 || line.length > __printed.room) return void __printed.omitted++;
    __printed.lines.push(line);
    __printed.room -= line.length;
};
const console = Object.freeze({log: __print, info: __print, debug: __print, warn: __print, error: __print, dir: __print, table: __print, trace: __print});
Object.defineProperty(globalThis, '__gents_console', {value: () => __printed.omitted === 0
    ? __printed.lines
    : [...__printed.lines, `(${__printed.omitted} more console lines omitted)`]});
const sleep = async milliseconds => {
    if (!Number.isSafeInteger(milliseconds) || milliseconds < 0)
        throw new TypeError('sleep expects a nonnegative integer number of milliseconds');
    return invoke({sleep_ms: milliseconds});
};
let __last_missing_tool = null;
let __last_missing_member = null;
let __last_discovery_call = null;
Object.defineProperty(globalThis, '__gents_last_missing', {value: () => JSON.stringify({
    tool: __last_missing_tool,
    member: __last_missing_member,
    discovery: __last_discovery_call,
})});
const __PROTO_PROPS = new Set([
    'toString', 'valueOf', 'toLocaleString',
    'constructor', 'prototype', '__proto__',
    'hasOwnProperty', 'isPrototypeOf', 'propertyIsEnumerable',
]);
const __TOOL_META_KEYS = ['name', 'description', 'parameters', 'signature', 'example'];
const __RESERVED_PROPS = new Set([...__TOOL_META_KEYS, 'then', 'toJSON', ...__PROTO_PROPS]);
const __isPrimitive = arg => {
    const kind = typeof arg;
    return kind === 'string' || kind === 'number' || kind === 'boolean';
};
const __isPrimitiveArray = arr => {
    if (!Array.isArray(arr)) return false;
    for (let i = 0; i < arr.length; i++) {
        if (!(i in arr) || !__isPrimitive(arr[i])) return false;
    }
    return true;
};
const __KEBAB_SUBCOMMAND_TOOLS = new Set(['config', 'db']);
const __normalizeChainSegment = (toolName, prop, declaredSubs) => {
    if (Array.isArray(declaredSubs) && declaredSubs.includes(prop)) return prop;
    let kebab = null;
    if (/^[a-z][a-z0-9]*(?:[A-Z][a-z0-9]*)+$/.test(prop)) {
        kebab = prop.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase();
    } else if (/^[a-z][a-z0-9]*(?:_[a-z0-9]+)+$/.test(prop)) {
        kebab = prop.replace(/_/g, '-');
    }
    if (kebab === null) return prop;
    if (__KEBAB_SUBCOMMAND_TOOLS.has(toolName) || (Array.isArray(declaredSubs) && declaredSubs.includes(kebab))) {
        return kebab;
    }
    return prop;
};
const __stripDuplicatePrefix = (toolName, items, prefix) => {
    const strs = items.map(String);
    if (
        prefix.length > 0
        && strs.length >= prefix.length
        && prefix.every((seg, idx) => strs[idx] === seg || __normalizeChainSegment(toolName, strs[idx]) === seg)
    ) {
        return strs.slice(prefix.length);
    }
    return strs;
};
const listTools = __tools_enabled ? (filter) => {
    if (filter !== undefined && filter !== null && typeof filter !== 'string')
        throw new TypeError('listTools expects an optional string filter');
    const res = __discover({op: 'list', filter: filter ?? null});
    __last_discovery_call = 'listTools';
    return res;
} : undefined;
const searchTools = __tools_enabled ? (query, limit = 8) => {
    if (typeof query !== 'string')
        throw new TypeError('searchTools expects a string query');
    if (!Number.isSafeInteger(limit) || limit <= 0)
        throw new TypeError('searchTools expects limit as a positive integer');
    const res = __discover({op: 'search', query, limit});
    __last_discovery_call = 'searchTools';
    return res;
} : undefined;
const describeTool = __tools_enabled ? (name) => {
    if (typeof name !== 'string' || name.trim() === '')
        throw new TypeError('describeTool expects a non-empty tool name string');
    const res = __discover({op: 'describe_tool', name});
    __last_discovery_call = 'describeTool';
    return res;
} : undefined;
const __DISCOVERY_HELPERS = Object.assign(Object.create(null), {listTools, searchTools, describeTool});
const tools = __tools_enabled ? (() => {
    let names;
    const surfaceNames = () => names ??= __discover({op: 'names'});
    const known = name => typeof name === 'string' && name !== 'then' && surfaceNames().includes(name);
    const callable = new Map();
    const tool = name => {
        if (!callable.has(name)) {
            let definition;
            const describe = () => definition ??= __discover({op: 'describe_one', name});
            const metaValue = (prop, displayName) => {
                if (prop === 'name') return displayName;
                if (prop === 'description') return describe().description;
                if (prop === 'parameters') return describe().parameters;
                if (prop === 'signature') return describe().signature;
                if (prop === 'example') return describe().example;
                return undefined;
            };
            const describeHint = () => {
                try {
                    const info = describe();
                    return `; expected ${info.signature} | Example: ${info.example}`;
                } catch (err) {
                    if (err?.name === 'ScriptHostProtocolMismatch') throw err;
                    return '';
                }
            };
            const buildCommandPayload = (argv, options) => {
                if (options === undefined) return {argv};
                const schemaProps = (describe().parameters && describe().parameters.properties) || {};
                const payload = {argv};
                const nestedOpts = {};
                for (const [k, v] of Object.entries(options)) {
                    if (k === 'argv') continue;
                    if (k === 'options' && v && typeof v === 'object' && !Array.isArray(v)) {
                        Object.assign(nestedOpts, v);
                    } else if (Object.prototype.hasOwnProperty.call(schemaProps, k)) {
                        payload[k] = v;
                    } else {
                        nestedOpts[k] = v;
                    }
                }
                if (Object.keys(nestedOpts).length > 0) payload.options = nestedOpts;
                return payload;
            };
            const call = async (...callArgs) => {
                __last_missing_tool = null;
                __last_missing_member = null;
                __last_discovery_call = null;
                if (callArgs.length === 0 || (callArgs.length === 1 && callArgs[0] === undefined)) {
                    return invoke({tool_name: name, arguments: {}});
                }
                const args = callArgs[0];
                if (Array.isArray(args)) {
                    let isCommand = false;
                    try {
                        isCommand = Boolean(describe().command);
                    } catch (err) {
                        if (err?.name === 'ScriptHostProtocolMismatch') throw err;
                    }
                    if (isCommand) {
                        const hasNoOptions = callArgs.length === 1 || (callArgs.length === 2 && callArgs[1] === undefined);
                        const hasValidOptions = callArgs.length === 2
                            && callArgs[1] !== null
                            && typeof callArgs[1] === 'object'
                            && !Array.isArray(callArgs[1]);
                        if (__isPrimitiveArray(args) && (hasNoOptions || hasValidOptions)) {
                            return invoke({
                                tool_name: name,
                                arguments: buildCommandPayload(args.map(String), hasValidOptions ? callArgs[1] : undefined),
                            });
                        }
                        throw new TypeError(`tools.${name} array form expects an array of primitive arguments and an optional options object${describeHint()}`);
                    }
                } else if (args !== null && typeof args === 'object') {
                    if (callArgs.length === 1 || (callArgs.length === 2 && callArgs[1] === undefined)) {
                        return invoke({tool_name: name, arguments: args});
                    }
                    throw new TypeError(`a tool call accepts a single arguments object (got ${callArgs.length} arguments)${describeHint()}`);
                }
                throw new TypeError(`a tool call expects an object of arguments${describeHint()}`);
            };
            const makeChain = prefix => {
                const displayName = `${name}.${prefix.join('.')}`;
                const step = async (...args) => {
                    const argv = prefix.slice();
                    let hasPositional = false;
                    let options;
                    for (let i = 0; i < args.length; i++) {
                        const arg = args[i];
                        if (arg === undefined && i === args.length - 1) continue;
                        if (__isPrimitive(arg)) {
                            argv.push(String(arg));
                            hasPositional = true;
                        } else if (__isPrimitiveArray(arg)) {
                            const items = !hasPositional
                                ? __stripDuplicatePrefix(name, arg, prefix)
                                : arg.map(String);
                            for (const item of items) argv.push(item);
                            hasPositional = true;
                        } else if (i === args.length - 1 && arg !== null && typeof arg === 'object' && !Array.isArray(arg)) {
                            options = arg;
                        } else {
                            throw new TypeError(`tools.${displayName} expects leading primitive arguments and an optional trailing options object${describeHint()}`);
                        }
                    }
                    if (options !== undefined && !hasPositional && __isPrimitiveArray(options.argv)) {
                        for (const item of __stripDuplicatePrefix(name, options.argv, prefix)) {
                            argv.push(item);
                        }
                    }
                    return call(buildCommandPayload(argv, options));
                };
                return new Proxy(step, {
                    get(target, prop) {
                        if (typeof prop === 'symbol') return Reflect.get(target, prop);
                        if (prop === 'then' || prop === 'toJSON') return undefined;
                        if (prop === 'toString') return () => `[tool ${displayName}]`;
                        if (prop === 'valueOf') return () => target;
                        if (__PROTO_PROPS.has(prop)) return Reflect.get(target, prop);
                        if (__TOOL_META_KEYS.includes(prop)) return metaValue(prop, displayName);
                        if (prop === 'argv' || prop === 'options') {
                            __last_missing_member = [name, prop];
                            __last_missing_tool = null;
                            __last_discovery_call = null;
                            return undefined;
                        }
                        __last_missing_tool = null;
                        __last_missing_member = null;
                        __last_discovery_call = null;
                        const nextSegment = prefix.length > 1 && prefix.includes('help')
                            ? prop
                            : __normalizeChainSegment(name, prop);
                        return makeChain([...prefix, nextSegment]);
                    },
                    has(target, prop) {
                        if (prop === 'argv' || prop === 'options') return false;
                        return __TOOL_META_KEYS.includes(prop) || Reflect.has(target, prop);
                    },
                    ownKeys() {
                        return __TOOL_META_KEYS.slice();
                    },
                    getOwnPropertyDescriptor(target, prop) {
                        if (__TOOL_META_KEYS.includes(prop)) {
                            return {value: metaValue(prop, displayName), enumerable: true, configurable: true, writable: false};
                        }
                        return Reflect.getOwnPropertyDescriptor(target, prop);
                    },
                });
            };
            const rootKeys = () => {
                const keys = __TOOL_META_KEYS.slice();
                const info = describe();
                if (info.command && Array.isArray(info.subcommands)) {
                    for (const sub of info.subcommands) {
                        if (!keys.includes(sub) && !__RESERVED_PROPS.has(sub) && sub !== 'argv' && sub !== 'options') keys.push(sub);
                    }
                }
                return keys;
            };
            const proxy = new Proxy(call, {
                get(target, prop) {
                    if (typeof prop === 'symbol') return Reflect.get(target, prop);
                    if (prop === 'then' || prop === 'toJSON') return undefined;
                    if (prop === 'toString') return () => `[tool ${name}]`;
                    if (prop === 'valueOf') return () => target;
                    if (__PROTO_PROPS.has(prop)) return Reflect.get(target, prop);
                    if (__TOOL_META_KEYS.includes(prop)) return metaValue(prop, name);
                    const info = describe();
                    if (info.command) {
                        if (prop === 'argv' || prop === 'options') {
                            __last_missing_member = [name, prop];
                            __last_missing_tool = null;
                            __last_discovery_call = null;
                            return undefined;
                        }
                        __last_missing_tool = null;
                        __last_missing_member = null;
                        __last_discovery_call = null;
                        return makeChain([__normalizeChainSegment(name, prop, info.subcommands)]);
                    }
                    const found = Reflect.get(target, prop);
                    if (found === undefined && typeof prop === 'string' && !__RESERVED_PROPS.has(prop)) {
                        __last_missing_member = [name, prop];
                        __last_missing_tool = null;
                        __last_discovery_call = null;
                    }
                    return found;
                },
                has(target, prop) {
                    if (__TOOL_META_KEYS.includes(prop)) return true;
                    if (prop === 'argv' || prop === 'options') return false;
                    const info = describe();
                    if (info.command && Array.isArray(info.subcommands) && info.subcommands.includes(prop)) return true;
                    return Reflect.has(target, prop);
                },
                ownKeys() {
                    return rootKeys();
                },
                getOwnPropertyDescriptor(target, prop) {
                    if (__TOOL_META_KEYS.includes(prop)) {
                        return {value: metaValue(prop, name), enumerable: true, configurable: true, writable: false};
                    }
                    const info = describe();
                    if (info.command && prop !== 'argv' && prop !== 'options' && Array.isArray(info.subcommands) && info.subcommands.includes(prop)) {
                        return {value: makeChain([prop]), enumerable: true, configurable: true, writable: false};
                    }
                    return Reflect.getOwnPropertyDescriptor(target, prop);
                },
            });
            callable.set(name, proxy);
        }
        return callable.get(name);
    };
    return new Proxy(Object.create(null), {
        get: (_, name) => {
            if (known(name)) {
                __last_missing_tool = null;
                __last_missing_member = null;
                __last_discovery_call = null;
                return tool(name);
            }
            if (typeof name === 'string' && Object.prototype.hasOwnProperty.call(__DISCOVERY_HELPERS, name)) {
                __last_missing_tool = null;
                __last_missing_member = null;
                return __DISCOVERY_HELPERS[name];
            }
            if (typeof name === 'string' && !__RESERVED_PROPS.has(name)) {
                __last_missing_tool = name;
                __last_missing_member = null;
                __last_discovery_call = null;
            }
            return undefined;
        },
        has: (_, name) => known(name),
        ownKeys: () => surfaceNames().slice(),
        getOwnPropertyDescriptor: (_, name) => known(name)
            ? {value: tool(name), enumerable: true, configurable: true, writable: false} : undefined,
    });
})() : undefined;
const __tool = name => {
    if (tools !== undefined && name in tools) return tools[name];
    throw new Error(`wait needs tools.${name}, which this request does not grant; Object.keys(tools) lists the tools it does`);
};
const wait = async (run, {timeout_ms = 60000} = {}) => {
    if (run !== null && typeof run === 'object' && run.ok === false) {
        const detail = typeof run.message === 'string' && run.message.trim() !== ''
            ? run.message
            : typeof run.error === 'string' && run.error.trim() !== ''
                ? run.error
                : typeof run.code === 'string' && run.code.trim() !== ''
                    ? run.code
                    : 'the run was refused (ok: false)';
        const next = run.next_call !== undefined && run.next_call !== null
            ? `; next_call: ${typeof run.next_call === 'string' ? run.next_call : JSON.stringify(run.next_call)}`
            : '';
        throw new Error(`${detail}${next}`);
    }
    if (run === null || typeof run !== 'object' || (typeof run.session_id !== 'string' && typeof run.tool_call_id !== 'string'))
        throw new TypeError('wait takes the receipt that agent new, agent message, config task run or process spawn returned');
    if (!Number.isSafeInteger(timeout_ms) || timeout_ms < 0)
        throw new TypeError('wait expects timeout_ms as a nonnegative integer number of milliseconds');
    if (typeof run.session_id !== 'string')
        return __tool('process')({argv: ['wait', run.tool_call_id], options: {timeout_secs: Math.max(1, Math.ceil(timeout_ms / 1000))}});
    const agent = __tool('agent');
    const readOptions = run.request_id != null ? {view: 'last', request_id: run.request_id} : {view: 'last'};
    const later = run.request_id != null
        ? `agent({argv: ["read", ${JSON.stringify(run.session_id)}], options: {view: "last", request_id: ${JSON.stringify(run.request_id)}}})`
        : `agent({argv: ["read", ${JSON.stringify(run.session_id)}], options: {view: "last"}})`;
    let waited = 0;
    for (let pause = 500; ; pause = Math.min(pause * 2, 10000)) {
        const seen = await agent({argv: ['read', run.session_id], options: readOptions});
        const request = seen.request ?? {};
        if (request.terminalized_at && (run.request_id == null || request.request_id === run.request_id)) {
            const message = seen.messages?.items?.[0] ?? {};
            let reply = message.text ?? null;
            try { reply = JSON.parse(reply); } catch {}
            return {reply, reply_truncated: message.text_truncated === true, ...request, session_id: run.session_id};
        }
        const state = request.lifecycle_state ?? 'not started';
        const step = Math.min(pause, timeout_ms - waited);
        if (step <= 0)
            throw new Error(`the run is still ${state} after ${timeout_ms} ms; call wait again with a larger timeout_ms, or return and read it later with ${later}`);
        try { await sleep(step); }
        catch (error) { throw new Error(`${error.message}; the run is still ${state}: return and read it later with ${later}`); }
        waited += step;
    }
};
const input = __input;
"#;

fn dispatch_discover<F>(
    raw: &str,
    catalog: &mut discover::Catalog,
    host: &F,
    stopped: &Cell<bool>,
) -> Value
where
    F: Fn(String) -> Result<String, HostError>,
{
    let req: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(error) => return json!({"error": format!("invalid discover request: {error}")}),
    };
    let outcome = match req["op"].as_str() {
        Some("names") => catalog.names(host).map(Value::from),
        Some("describe_one") => match req["name"].as_str() {
            Some(name) => catalog
                .describe_one(name, host)
                .map(|def| discover::describe_one_payload(&def)),
            None => Err(discover::DiscoverError::Failed(
                "describe_one requires name".to_owned(),
            )),
        },
        Some("list") => catalog.list_tools(req["filter"].as_str(), host),
        Some("search") => match req["query"].as_str() {
            Some(query) => {
                let limit = req["limit"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(discover::DEFAULT_SEARCH_LIMIT);
                catalog.search_tools(query, limit, host)
            }
            None => Err(discover::DiscoverError::Failed(
                "search requires query".to_owned(),
            )),
        },
        Some("describe_tool") => match req["name"].as_str() {
            Some(name) => catalog.describe_tool(name, host),
            None => Err(discover::DiscoverError::Failed(
                "describe_tool requires name".to_owned(),
            )),
        },
        Some("enrich_error") => {
            let name = req["name"].as_str().unwrap_or("");
            let error = req["error"].as_str().unwrap_or("");
            if !discover::looks_like_arg_error(error) {
                Ok(Value::String(error.to_owned()))
            } else {
                let def = match catalog.cached_def(name).cloned() {
                    Some(def) => Some(def),
                    None => match catalog.describe_one(name, host) {
                        Ok(def) => Some(def),
                        Err(discover::DiscoverError::Stopped) => {
                            stopped.set(true);
                            return json!({"error": CANCELLED});
                        }
                        Err(_) => None,
                    },
                };
                Ok(Value::String(discover::enrich_tool_error(
                    name,
                    error,
                    def.as_ref(),
                )))
            }
        }
        other => Err(discover::DiscoverError::Failed(format!(
            "unknown discover op {other:?}"
        ))),
    };
    match outcome {
        Ok(value) => json!({"ok": value}),
        Err(discover::DiscoverError::Stopped) => {
            stopped.set(true);
            json!({"error": CANCELLED})
        }
        Err(discover::DiscoverError::Protocol(message)) => json!({"protocol": message}),
        Err(discover::DiscoverError::Failed(message)) => json!({"error": message}),
    }
}

/// Afterburner's bundled interpreter exposes a fixed host-function set.
/// This guest embeds QuickJS so its JavaScript can call the generic Gents import.
pub fn run<F>(request: &Value, host: F) -> Result<Value, String>
where
    F: Fn(String) -> Result<String, HostError> + 'static,
{
    let enabled = request["tool_calls"] == true && request["with_tools"] != false;
    if let Some(topic) = request["help"].as_str() {
        let granted = if enabled {
            let mut catalog = discover::Catalog::default();
            catalog.names(&host).map_err(|e| e.into_message())?
        } else {
            Vec::new()
        };
        return help::answer(topic, enabled, &granted);
    }
    if let Some(discover_val) = request.get("discover").filter(|v| !v.is_null()) {
        let query = discover_val.as_str().ok_or(
            r#"discover must be a string: "list", "list <filter>", "search <query>", or "describe <name>""#,
        )?;
        return discover::answer(query, enabled, &host);
    }
    let source = request["script"]
        .as_str()
        .ok_or(r#"script must be a JavaScript string; call with {"script": "..."}, {"discover": "list"|"search <q>"|"describe <name>"}, or {"help": "topics"}"#)?;
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    let host = Rc::new(host);
    let catalog = Rc::new(RefCell::new(discover::Catalog::default()));
    let stopped = Rc::new(Cell::new(false));
    let (probe, probe_stopped) = (host.clone(), stopped.clone());
    let mut checks = 0;
    runtime.set_interrupt_handler(Some(Box::new(move || {
        checks += 1;
        if !probe_stopped.get() && checks % PROBE_EVERY == 0 {
            probe_stopped.set(probe(PROBE.into()) == Err(HostError::Stopped));
        }
        probe_stopped.get()
    })));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx| {
        let (call_host, call_stopped) = (host.clone(), stopped.clone());
        let host_fn = Function::new(ctx.clone(), move |request: String| {
            call_host(request).unwrap_or_else(|error| {
                let error = match error {
                    HostError::Stopped => {
                        call_stopped.set(true);
                        CANCELLED.into()
                    }
                    HostError::Failed(error) => error,
                };
                json!({"error": error}).to_string()
            })
        })
        .map_err(|e| e.to_string())?;
        ctx.globals()
            .set("__gents_host", host_fn)
            .map_err(|e| e.to_string())?;

        let (disc_host, disc_catalog, disc_stopped) =
            (host.clone(), catalog.clone(), stopped.clone());
        let discover_fn = Function::new(ctx.clone(), move |request: String| {
            dispatch_discover(
                &request,
                &mut disc_catalog.borrow_mut(),
                &*disc_host,
                &disc_stopped,
            )
            .to_string()
        })
        .map_err(|e| e.to_string())?;
        ctx.globals()
            .set("__gents_discover", discover_fn)
            .map_err(|e| e.to_string())?;

        ctx.globals()
            .set("__tools_enabled", enabled)
            .map_err(|e| e.to_string())?;
        ctx.globals()
            .set("__console_chars", CONSOLE_CHARS)
            .map_err(|e| e.to_string())?;
        let input = ctx
            .json_parse(request.get("input").unwrap_or(&Value::Null).to_string())
            .map_err(|e| e.to_string())?;
        ctx.globals()
            .set("__input", input)
            .map_err(|e| e.to_string())?;
        let program = format!("(async () => {{ {API}\nreturn await (async () => {{\n{source}\n}})(); }})().then(value => {{ const encoded = JSON.stringify(value) ?? 'null'; const console = __gents_console(); return console.length === 0 ? encoded : `{{\"result\":${{encoded}},\"console\":${{JSON.stringify(console)}}}}`; }})");
        let printed = || -> Vec<String> {
            ctx.globals()
                .get::<_, Function>("__gents_console")
                .and_then(|printed| printed.call(()))
                .unwrap_or_default()
        };
        let last_missing = || -> (Option<String>, Option<(String, String)>, Option<String>) {
            let raw: Option<String> = ctx
                .globals()
                .get::<_, Function>("__gents_last_missing")
                .and_then(|f| f.call(()))
                .ok();
            let Some(raw) = raw else {
                return (None, None, None);
            };
            let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
                return (None, None, None);
            };
            let tool = parsed["tool"].as_str().map(str::to_owned);
            let member = parsed["member"].as_array().and_then(|pair| {
                Some((
                    pair.first()?.as_str()?.to_owned(),
                    pair.get(1)?.as_str()?.to_owned(),
                ))
            });
            let discovery = parsed["discovery"].as_str().map(str::to_owned);
            (tool, member, discovery)
        };
        // Host calls made while the job queue drains wait in the guest and go
        // to the host together once it is empty, so calls a script starts
        // before awaiting any of them reach the host as one batch.
        let flush = || -> rquickjs::Result<bool> {
            ctx.globals().get::<_, Function>("__gents_flush")?.call(())
        };
        let evaluate = || -> rquickjs::Result<String> {
            let promise: Promise = ctx.eval(program)?;
            // A script can catch the failed call and the interruption of a
            // function it awaited, so a stop is checked between jobs too.
            while !stopped.get() {
                if promise.state() != PromiseState::Pending {
                    flush()?;
                    if stopped.get() {
                        break;
                    }
                    return promise.result().unwrap_or(Err(rquickjs::Error::WouldBlock));
                }
                if !ctx.execute_pending_job() && !flush()? {
                    break;
                }
            }
            Err(rquickjs::Error::WouldBlock)
        };
        let output = evaluate().map_err(|error| {
            if stopped.get() {
                return CANCELLED.into();
            }
            let mut text = error.to_string();
            let mut hint = None;
            if error.is_exception() {
                let exception = ctx.catch();
                if let Some(object) = exception.as_object() {
                    let message = object
                        .get::<_, String>("message")
                        .unwrap_or_else(|_| error.to_string());
                    let stack = object.get::<_, String>("stack").unwrap_or_default();
                    if enabled && message == "not a function" {
                        let (missing_tool, missing_member, discovery_call) = last_missing();
                        if missing_tool.is_some() || missing_member.is_some() {
                            let member_ref = missing_member
                                .as_ref()
                                .map(|(t, p)| (t.as_str(), p.as_str()));
                            hint = Some(catalog.borrow_mut().unknown_call_hint_with_host(
                                missing_tool.as_deref(),
                                member_ref,
                                &*host,
                            ));
                        } else if let Some(helper) = discovery_call {
                            let cleaned = strip_js_strings_and_comments(source);
                            if cleaned.contains(".catch")
                                || cleaned.contains(".then")
                                || cleaned.contains(".finally")
                            {
                                hint = Some(format!(
                                    "Hint: {helper}() is synchronous (returns data directly, not a Promise); call it without await, .catch(), or .then()."
                                ));
                            }
                        }
                    } else if message.contains("require is not defined")
                        || message.contains("'require' is not defined")
                    {
                        let granted = if enabled {
                            match catalog.borrow_mut().names(&*host) {
                                Ok(names) => names,
                                Err(discover::DiscoverError::Stopped) => {
                                    stopped.set(true);
                                    return CANCELLED.into();
                                }
                                Err(_) => Vec::new(),
                            }
                        } else {
                            Vec::new()
                        };
                        hint = Some(require_unavailable_hint(enabled, &granted));
                    } else if message == "tools is not initialized"
                        || message.contains("'tools' is not initialized")
                        || message.contains("Cannot access 'tools' before initialization")
                    {
                        hint = Some(TOOLS_TDZ_HINT.to_owned());
                    } else if enabled {
                        hint = kebab_dot_chain_hint(source, &message);
                    }
                    text = format!("{message}\n{stack}");
                }
            }
            let printed = printed();
            if !printed.is_empty() {
                text = format!("{text}\nconsole:\n{}", printed.join("\n"));
            }
            match hint {
                Some(hint) => format!("{text}\n{hint}"),
                None => text,
            }
        })?;
        serde_json::from_str(&output).map_err(|e| e.to_string())
    })
}

fn undefined_identifier(message: &str) -> Option<&str> {
    let prefix = message.strip_suffix(" is not defined")?;
    let trimmed = prefix
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(prefix);
    (!trimmed.is_empty() && trimmed.bytes().all(is_ident_char)).then_some(trimmed)
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn strip_js_strings_and_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                out.push(b' ');
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    out.push(b' ');
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                out.push(b' ');
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    out.push(b' ');
                    i += 1;
                }
                if i + 1 < bytes.len() {
                    out.extend_from_slice(b"  ");
                    i += 2;
                }
            }
            quote @ (b'\'' | b'"') => {
                out.push(b' ');
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        out.extend_from_slice(b"  ");
                        i += 2;
                        continue;
                    }
                    let done = bytes[i] == quote;
                    out.push(b' ');
                    i += 1;
                    if done {
                        break;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn kebab_to_camel(kebab: &str) -> String {
    let mut out = String::with_capacity(kebab.len());
    let mut upper = false;
    for ch in kebab.chars() {
        if ch == '-' {
            upper = true;
        } else if upper {
            out.push(ch.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn kebab_dot_chain_hint(source: &str, message: &str) -> Option<String> {
    let ident = undefined_identifier(message)?;
    let cleaned = strip_js_strings_and_comments(source);
    let bytes = cleaned.as_bytes();
    let needle = format!("-{ident}");
    let mut search_from = 0;
    while let Some(rel) = cleaned[search_from..].find(&needle) {
        let hyphen_pos = search_from + rel;
        let ident_end = hyphen_pos + needle.len();
        search_from = hyphen_pos + 1;
        if bytes.get(ident_end).is_some_and(|&b| is_ident_char(b)) {
            continue;
        }
        let mut left_start = hyphen_pos;
        while left_start > 0 && is_ident_char(bytes[left_start - 1]) {
            left_start -= 1;
        }
        if left_start == hyphen_pos || !is_ident_start(bytes[left_start]) {
            continue;
        }
        if left_start == 0 || bytes[left_start - 1] != b'.' {
            continue;
        }
        let dot_pos = left_start - 1;
        let mut base_start = dot_pos;
        while base_start > 0
            && (is_ident_char(bytes[base_start - 1]) || bytes[base_start - 1] == b'.')
        {
            base_start -= 1;
        }
        let base = &cleaned[base_start..dot_pos];
        if base.is_empty()
            || base.starts_with('.')
            || base.ends_with('.')
            || base.contains("..")
            || !is_ident_start(base.as_bytes()[0])
        {
            continue;
        }
        if base != "tools" && !base.starts_with("tools.") {
            continue;
        }
        let mut kebab_end = ident_end;
        while bytes.get(kebab_end) == Some(&b'-') {
            let seg_start = kebab_end + 1;
            let mut seg_end = seg_start;
            while seg_end < bytes.len() && is_ident_char(bytes[seg_end]) {
                seg_end += 1;
            }
            if seg_end == seg_start {
                break;
            }
            kebab_end = seg_end;
        }
        let left = &cleaned[left_start..hyphen_pos];
        let kebab = &cleaned[left_start..kebab_end];
        let supports_camel = base == "tools.config"
            || base.starts_with("tools.config.")
            || base == "tools.db"
            || base.starts_with("tools.db.");
        if supports_camel {
            let camel = kebab_to_camel(kebab);
            return Some(format!(
                "Hint: JavaScript parses '{base}.{kebab}' as subtraction ({base}.{left} - {ident}). Use bracket syntax {base}[\"{kebab}\"] or camelCase {base}.{camel} instead."
            ));
        }
        return Some(format!(
            "Hint: JavaScript parses '{base}.{kebab}' as subtraction ({base}.{left} - {ident}). Use bracket syntax {base}[\"{kebab}\"] instead."
        ));
    }
    None
}
