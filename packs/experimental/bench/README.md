# Gents Bench (`gents/bench`)

Follow evaluations on the connected node, inspect individual trials, browse cases, and launch new runs from Gents Desktop. This is an experimental UI pack. It does not install suites, profiles, agents, inference slots or plugins.

## Use Bench

- **Runs** opens first. Live progress counts recorded outcomes, including non-evidence. History shows passes out of scored trials. Use **Columns** to change the model, split, start time and historical mean score columns. Search includes full titles, run IDs and profiles. Open a row for run metadata, trial results, checks, session evidence and cancellation with confirmation.
- **Suites → All cases** lists visible cases across definitions. Sort by a heading (ascending, descending, then default), or use **Sort by** on small screens. Filter by split or execution class, or search by suite, tag, case ID or prompt preview. **Checks** sums acceptance and development check counts, not trial outcomes. **Columns** can show those counts separately, plus the suite category and definition tags. Missing counts are not zeroes.
- **Suites → Groups** organizes cases by suite category, split, execution class or available tags. Tags can overlap. Choose a group and, if necessary, a suite to get the same table scoped to that selection. Held-out cases are not browsable. Select a row to load the exact case, then use **Previous case**, **Next case** or **Back to cases** without losing the current sort and filters. View preferences are local to the mounted Page.
- **New Run** configures one case, selected cases, a whole suite or a batch, with profiles, scope and trial counts. Catalog filters do not change launch scope. Check the selected cases, split and planned slots before submitting. The inspector also offers a one-trial shortcut. Host-bash suites must use the CLI. Desktop owns the destination and OAuth confirmation.
- **Comparison** separates mean reduced scores from actual trial pass rates. Compare completed node runs and pinned `BenchBaseline` documents, or drill back into the source runs. Pinning a completed single-cell run with scored trials records its provenance. There are no seeded baselines.

## Requirements and installation

Use a Desktop host and connected node supporting the `eval` Page capability and the eval operator API. Install eval definitions and enable inference profiles on the destination for launches. The host and node enforce authorization.

Build from the repository root and review the pack with the Gents `config` tool:

```text
["pack", "check", "packs/experimental/bench"]
["pack", "build", "packs/experimental/bench"]
["pack", "preview", "install", "./packs/experimental/gents.bench-0.3.0.pack"]
```

Use the actual `out` path from the build. For an existing `gents/bench` installation, preview `update` instead of `install`. Check the destination, digest, grants, schema changes and edited documents. Back up local changes before choosing overwrite; keeping a locally edited Page may retain an older UI. After approval, follow the ready preview's apply instructions. Open Packs once, then choose Bench in the sidebar.

## Authority and data handling

`Page/bench` uses `ctx.eval` for catalog, case detail, run listings, run and trial detail, launching, cancelling, live run events and native trial tabs. It never reads protected eval collections via datastore tools. If streaming is absent, quiet or interrupted, Bench can refresh run snapshots instead. The run list refreshes periodically. Node changes reset the selection and close old subscriptions.

The Page receives only these datastore tools:

| Surface | Tools | Access |
| --- | --- | --- |
| `bench-baselines` | `list_bench_baselines`, `upsert_bench_baseline` | Pack-owned `BenchBaseline` schema. Rates are integer basis points and costs are micro-dollars. |
| `bench-trial-messages` | `list_bench_trial_messages` | Read-only query on the node's existing `AgentMessage` collection. Requires both `session_id` and `node_did`; projects those fields plus `sequence`, `role`, `blocks` and `created_at`. |

**Review message access before installation**, especially when upgrading from a baseline-only build. Session messages and tool payloads may be sensitive. The two required filters narrow the query but do not authorize it or prove a session is an eval. Install only where the Page is trusted with message access under the node's policies. The inspector uses a session ID reported for the trial, checks returned rows against both IDs and can fall back to retained eval evidence if messages are unavailable.

## Validation

```sh
node --test packs/experimental/bench/tests/*_test.mjs
make test-bench
```

The repository suite checks pack build and verification, config and authority contracts, installation in a fresh test home, and UI model behavior. For a manual smoke test, open a case from a sorted table, return to the same row, then open a case through **Groups**. Confirm the rows and counts change with the filters without starting a run.
