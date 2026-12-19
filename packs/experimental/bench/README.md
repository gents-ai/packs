# Gents Bench (`gents/bench`)

Gents Bench is the Desktop UI pack for running, inspecting, and comparing Gents evaluations on the currently connected runtime node.

## Purpose

- **Scorecard (Model × Suite Heatmap):** Compare completed live `EvalRun` results against pinned `BenchBaseline` records stored on the connected node across the `val28` suite categories (`composite-apps`, `access-matrix`, `org-lifecycle`, `breaking-migration`, `live-views`, `operations-triage`, `inherited-node-repair`, `pack-release-lifecycle`) and any other installed suites. Distinguishes actual trial pass rate (`passed / scored`) from mean reduced score (`headline_bp`).
- **Catalog & Case Inspector (Single-Case First):** Browse installed `EvalDefinition` suites with execution-class badges (`Isolated`, `Pooled`, `Multi-Node`), read each case's exact outcome prompt, `definition_fixtures`, `case_fixtures`, stage continuations, and check criteria side-by-side, and launch a single-trial run with live streaming in one click.
- **Launcher Drawer:** Select one or more configured inference profiles on the connected node (clearly badging `OAuth` subscription accounts), choose single case, selected cases, full suite, or multi-suite batch, pick execution scope (`auto` / `isolated` / `pooled`) and trial counts, and launch through the node's supervisor.
- **Live Run Matrix & Native Tabs:** Follow active runs over SSE (`ctx.eval.streamRun`) with active, passed, failed, and not-evidence slot counts, cancel active runs, pin completed runs as `BenchBaseline` records with run provenance, open any active or completed trial in a native Desktop tab (`ctx.eval.openTrialTab`), or fan out active trials into tabs (`ctx.eval.openTrialTabs`). When native trial tabs are unavailable, an inline Trial Inspector renders `OutcomeKind`-classified verdicts, unmet checks, evidence, node `trial_home` path, and retained transcripts.

## Installation

```sh
gents config pack install bench --home <initialized-home>
```

No inference slots, agents, or WASM plugins are installed. Installation creates:

- `BenchBaseline` collection schema (`schemas/bench_baseline.graphql`)
- `DatastoreToolSurface/bench-baselines` (`list_bench_baselines`, `upsert_bench_baseline`)
- `Page/bench` declaring `"capabilities": ["eval"]` and data access narrowed to `bench-baselines`

## Bindings and prerequisites

- A connected Gents runtime exposing the `/eval/*` operator seam (`gents-protocol::operations::eval`) and a Desktop host exposing `ctx.eval` to pages that declare `"capabilities": ["eval"]`.
- At least one installed `EvalDefinition` and one configured `InferenceProfile` on the connected node to launch runs. Until runs complete or baselines are pinned, the Scorecard shows an empty state.

## Tool and workspace authority

- **Pure thin-client UI pack:** Ships zero WASM plugins, zero agents, and zero host filesystem/shell access.
- **Protected eval collections stay untouched:** `EvalDefinition`, `EvalRun`, `EvalTrial`, and `EvalVerdict` remain protected from `ctx.data`. All eval reads and mutations go through the explicit `"eval"` page capability (`ctx.eval.*`), which requires owner/admin authorization on the connected node.
- **Pack-owned baselines via `ctx.data`:** Only the pack-owned `BenchBaseline` collection is accessed through `ctx.data` (`bench-baselines` surface via `useQuery` / `useWrite`).
- **Fail-closed `host_bash` and OAuth safety:** Definitions requiring `host_bash` are refused in the UI and unconditionally refused over HTTP by the host. The page submits only `UxEvalLaunchInput` (the trusted Desktop shell injects `node_did`, forces `allow_host_bash: false`, and prompts natively before setting `allow_node_oauth: true` for any `uses_node_oauth` profile).

## Inputs and outputs

### `ctx.eval` port contract

Matches `apps/gents-desktop/src/ui/sandbox/contract.ts`, `crates/gents-protocol/src/operations/eval.rs`, and `crates/gents-desktop-bridge/src/eval_client.rs`:

- `catalog()` → `EvalCatalogResponse`
- `caseDetail(definitionId, caseId)` → `EvalCaseDetailResponse`
- `launch(UxEvalLaunchInput)` → `EvalLaunchReceipt`
- `launchBatch(UxEvalLaunchBatchInput)` → `EvalBatchLaunchReceipt`
- `cancel(runId)` → `EvalCancelReceipt`
- `listRuns()` → `EvalRunsListResponse`
- `runDetail(runId)` → `EvalRunDetailResponse`
- `streamRun(runId, listener)` → `Promise<() => void>` (`EvalRunWatchEvent`: `snapshot`, `complete`, `reconnecting`, `error`)
- `trialDetail(runId, trialId)` → `EvalTrialDetailResponse`
- `openTrialTab({ runId, trialId, caseId?, definitionId?, cellId? })` → `Promise<void>` / `openTrialTabs(trials[])` → `Promise<{ opened: number }>` (native Desktop trial tabs with graceful inline fallback)

### `BenchBaseline` documents

Pack-owned baseline records stored in DefraDB (`schemas/bench_baseline.graphql`) with integer basis points (`pass_rate_bp`, `0..10000`) and micro-dollars (`cost_usd_micros`). No fabricated placeholder baselines are shipped; baselines are pinned from real completed runs or written directly by the operator with provenance in `notes`.

## Completion and failure semantics

- Node switches are observed via `ctx.onEvent('shell-changed', ...)`, immediately clearing node-scoped catalog, run, and draft state and closing active SSE streams.
- Missing `ctx.eval` capability degrades cleanly: pinned `BenchBaseline` records remain viewable in Scorecard while Catalog, Launcher, and Live Runs report the required `"eval"` capability.
- Unavailable `openTrialTab` / `openTrialTabs` falls back automatically to the inline Trial Inspector using `ctx.eval.trialDetail`.

## Validation

```sh
gents config pack ux lint packs/experimental/bench/pages/bench/page.js
gents config pack check packs/experimental/bench
make test-bench
```

## Operational history

- `0.1.0`: Initial release for Gents Bench Desktop UI (Scorecard heatmap, Catalog & single-case inspector, Launcher drawer, Live Run Matrix with SSE streaming, native trial tabs, and inline fallback inspector).
