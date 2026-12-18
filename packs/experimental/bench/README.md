# Gents Bench (`gents/bench`)

Gents Bench is the Desktop UI pack for running, inspecting, and comparing Gents evaluations on the currently connected runtime node.

## Purpose

- **Scorecard (Model × Suite Heatmap):** Compare pack-owned `BenchBaseline` reference scores (`gpt-6.3-astra`, Claude Sonnet 4.6, DeepSeek-V4.1-Flash, Qwen4-35B-A3B, Mistral `nomochonk-small` / `nomochonk-nano`, and RL checkpoints) alongside completed live `EvalRun` results on the connected node across the `val28` suite categories (`composite-apps`, `access-matrix`, `org-lifecycle`, `breaking-migration`, `live-views`, `operations-triage`, `inherited-node-repair`, `pack-release-lifecycle`) and any other installed suites.
- **Catalog & Case Inspector (Single-Case First):** Browse installed `EvalDefinition` suites with execution-class badges (`Isolated`, `Pooled`, `Multi-Node`), read each case's exact outcome prompt, `definition_fixtures`, `case_fixtures`, stage continuations, and check criteria side-by-side, and launch a single-trial run with live streaming in one click.
- **Launcher Drawer:** Select one or more configured inference profiles on the connected node (clearly badging `OAuth` subscription accounts), choose single case, selected cases, full suite, or multi-suite batch, pick execution scope (`auto` / `isolated` / `pooled`) and trial counts, and launch through the node's supervisor.
- **Live Run Matrix & Native Tabs:** Follow active runs over SSE (`ctx.eval.streamRun`) with active, passed, failed, and not-evidence slot counts, cancel active runs, open any active or completed trial in a native Desktop tab (`ctx.eval.openTrialTab`), or fan out active trials into tabs (`ctx.eval.openTrialTabs`). When native trial tabs are unavailable (for example in standalone preview), an inline Trial Inspector renders verdicts, unmet checks, evidence, and retained transcripts.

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
- At least one installed `EvalDefinition` (for example from a suite pack) and one configured `InferenceProfile` on the connected node to launch runs. Reference baselines render in the Scorecard even before any suite is installed.

## Tool and workspace authority

- **Pure thin-client UI pack:** Ships zero WASM plugins, zero agents, and zero host filesystem/shell access.
- **Protected eval collections stay untouched:** `EvalDefinition`, `EvalRun`, `EvalTrial`, and `EvalVerdict` remain protected from `ctx.data`. All eval reads and mutations go through the explicit `"eval"` page capability (`ctx.eval.*`), which requires owner/admin authorization on the connected node.
- **Pack-owned baselines via `ctx.data`:** Only the pack-owned `BenchBaseline` collection is accessed through `ctx.data` (`bench-baselines` surface), bound to the selected runtime node via `expectedNodeDid`.
- **Fail-closed `host_bash` and OAuth safety:** Definitions requiring `host_bash` are marked non-launchable over HTTP (`allow_host_bash` is always `false`). Selecting any profile with `uses_node_oauth: true` surfaces an explicit OAuth badge and relies on the trusted Desktop shell's native consent confirmation before `allow_node_oauth: true` is sent.

## Inputs and outputs

### `ctx.eval` port contract

The page consumes the typed eval seam matching `crates/gents-protocol/src/operations/eval.rs`:

- `catalog()` → `EvalCatalogResponse`
- `caseDetail(definitionId, caseId)` → `EvalCaseDetailResponse`
- `launch(EvalLaunchRequest)` → `EvalLaunchReceipt`
- `launchBatch(EvalBatchLaunchRequest)` → `EvalBatchLaunchReceipt`
- `cancel(EvalCancelRequest)` → `EvalCancelReceipt`
- `listRuns()` → `EvalRunsListResponse`
- `runDetail(runId)` → `EvalRunDetailResponse`
- `streamRun(runId, listener)` → `Promise<() => void>` (SSE snapshots, `complete`, `expired`, `timeout`, `revoked`, `error`)
- `trialDetail(runId, trialId)` → `EvalTrialDetailResponse`
- `openTrialTab(target)` / `openTrialTabs(targets)` → optional native Desktop tab openers with graceful inline fallback

### `BenchBaseline` documents

Pack-owned reference baseline records stored in DefraDB (`schemas/bench_baseline.graphql`) with integer basis points (`pass_rate_bp`, `0..10000`) and micro-dollars (`cost_usd_micros`). Built-in reference rows in `fixtures/reference_baselines.json` can be seeded into the connected node's store or supplemented with custom checkpoints.

## Completion and failure semantics

- Switching the selected runtime node cancels active SSE subscriptions, clears node-scoped run/catalog state, and reloads from the newly selected node.
- Missing `ctx.eval` capability degrades cleanly: the Scorecard remains usable with reference baselines while Catalog, Launcher, and Live Runs report the required `"eval"` capability clearly.
- Unavailable `openTrialTab` / `openTrialTabs` falls back automatically to the inline Trial Inspector using `ctx.eval.trialDetail`.
- Run cancellation dispatches `ctx.eval.cancel` and refreshes run status; `held_out` cases are never exposed by the catalog or case inspector.

## Validation

```sh
gents config pack ux lint packs/experimental/bench/pages/bench/page.js
gents config pack check packs/experimental/bench
make test-bench
```

## Operational history

- `0.1.0`: Initial release for Gents Bench Desktop UI (Scorecard heatmap, Catalog & single-case inspector, Launcher drawer, Live Run Matrix with SSE streaming, native trial tabs, and inline fallback inspector).
