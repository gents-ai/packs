# Gents WASM Plugins (`gents::plugins`)

Use a sealed WASM plugin whenever a rule, calculation, or validation must be deterministic across agents and pages. Plugin IDs must be `snake_case` (lowercase letters, digits, underscores, starting with a letter). Author and build plugins with `config source` (`kind: "plugin"`, `config help source plugin`; load `gents::source` for workspace lifecycle and receipts). **JavaScript and TypeScript plugins compile in-process without `enable_pack_authority`** (via `oxc` + embedded QuickJS-in-WASM, no external `javy` toolchain) and accept `module.exports = (input) => ({ ok: true })`, `export default`, or `export function main`. Only native plugins (`rust`, `go`, `c`, `python`) require `self_config.enable_pack_authority` (compiled offline in the command sandbox). Use `config plugin` (`list`, `get`, `run`) for runtime inspection and execution of installed plugins. Keep plugins pure (pass any randomness seed in input).

## Contract

One JSON value in, one out. Return refusals as structured data, e.g. `{ "ok": false, "refusal": { "code": "...", "message": "..." } }`.

## Reading (`data_calls`) and writing (`writes`)

Declare collection access on `spec.data` in the `config source` workspace (**without `spec.data`, the plugin cannot read and the host silently ignores `"writes"` and returns it as plain JSON output**):

```json
"data": { "collections": ["GameEvent"], "ops": ["query", "insert"], "stamped": {} }
```

To read, return an object with `data_calls.requests` (**a bare array is refused**):

```json
{ "data_calls": { "requests": [{ "id": "log", "query": { "collection": "GameEvent", "filter": { "game_id": { "_eq": "g1" } }, "order": { "seq": "ASC" }, "limit": 256, "fields": ["seq", "kind"] } }] } }
```

The host re-invokes the plugin with `input.data_results.<id>.result.rows` (max **256 rows** per query, page with `offset`; max **64 rounds** per call).

To write, attach `"writes"` to the final output (max **100 writes** per call, committed atomically). Use `"insert"` (**not `"create"`**), omit any `stamped` fields from `write.fields` (the host stamps them), and rely on `@index(unique: true)` in collection SDL for `on_conflict` (`"ignore"` or `"fail"`):

```json
{ "ok": true, "writes": [{ "op": "insert", "collection": "GameEvent", "fields": { "seq": 12 } }] }
```

## Testing, wiring, and export

- Build via `config source build ID` (`set: { kind: "plugin", spec, files }` with `src/main.EXT` and at least one `tests/*.json` `{"input": JSON, "expect": JSON}`; any failure prevents install), dry-run with `source run ID`, install with `source preview install ID` -> `source install ID` (`options.digest`; needs `self_config.enable_pack_install`), and exercise runtime data/host behavior on the installed artifact with `config plugin run node/NAME` (`options.input`; inspect with `config plugin list` / `config plugin get node/NAME`).
- **Install ≠ wire:** wire `node/NAME` into each caller's `Tools` via `pack wire node/NAME` (or preserve existing `integrations.plugins` on `tools update`); own `Tools` changes take effect on your **next top-level tool call, not later lines in the same `script`** (return from the script and call the plugin next without ending your reply). Rebuilds automatically move existing pins (`selections_moved`).
- To ship in a pack, `config pack export` automatically exports the `SourceWorkspace` backing wired `node/NAME` plugins under the pack's namespace (or pass `options.source` / `--source ID`, or declare `manifest.json` `plugins`) and selects `<namespace>/NAME`: **never pin `node/NAME`** in `pack_config.json`.
