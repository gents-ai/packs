# SQLite to DefraDB

Migrate an application's storage layer before migrating its data. Start with
the application repository and its tests. Keep production databases off the
workstation running the pack.

| Stage | What the developer gets |
| --- | --- |
| Discover | SQLite dependencies, schema, query sites, missing tests and compatibility risks |
| Approve | A plan tied to a Git revision and an exact list of files |
| Rewrite | An isolated workspace with embedded DefraDB behind the application interface |
| Rehearse | The original tests against both backends, then an upgrade on disposable data |
| Review | Findings bound to the writer's sealed receipt. Integration stays with the developer. |

The Gents workflow supports project-specific changes. The included local
converter is narrower. It handles the [Swift task application](fixtures/swift_app/README.md)
and projects with that exact storage contract. It reports other projects for
manual review. It cannot automatically translate arbitrary SQL or ORM code.

## Configuration

Use a clean Git checkout with sanitized fixtures and a dedicated Gents home.
The pack binds one repository per home. Use a runtime with native workspace
callbacks, an initialized home, and three configured inference profiles.
Use local profiles for private repositories unless the developer has
authorized disclosure to a remote provider. Restrict approval creation to
trusted operators. A document's status string does not authenticate its author.

```sh
export GENTS_DEFRA_MIGRATION_ROOT=/absolute/path/to/app
gents config pack install ./packs/experimental/defra_migration \
  --home "$GENTS_HOME" --grant-authority \
  --inference-slot planner="$PLANNER_PROFILE" \
  --inference-slot writer="$WRITER_PROFILE" \
  --inference-slot reviewer="$REVIEWER_PROFILE"
```

The planner and reviewer have read-only access. The writer can edit files and
run shell commands in its workspace with network access disabled. Pre-stage
reviewed dependencies. Test commands run application code, including build
scripts. Only authorize trusted projects, with no production credentials or
personal databases in the workspace. Pack permissions do not sandbox the
standalone commands below.

## Usage

Create a request for the exact source revision. Give every attempt a new
work unit and branch. Set `SESSION_ID` to the originating Gents session.

```sh
base=$(git -C "$GENTS_DEFRA_MIGRATION_ROOT" rev-parse HEAD)
unit="defra-migration:$(uuidgen)"
gents utils data document create DefraMigrationRequest --home "$GENTS_HOME" \
  --json "$(jq -nc --arg id "$unit" --arg sha "$base" --arg session "$SESSION_ID" '{
    work_unit_id:$id, repository_id:"defra-migration-repository",
    base_sha:$sha, attempt:1, handoff_id:$id, reply_session_id:$session,
    instructions:"Replace SQLite with embedded DefraDB. Preserve the existing task API and tests.",
    fixture_paths:"[]", status:"requested"
  }')"
```

Review the resulting `DefraMigrationPlan`. Check every query, key, transaction,
relationship, index, authorization decision and error case. Require parity
for nulls, Unicode, ordering and ID generation. Resolve blockers and request
a revised plan before approval. Export the **single reviewed plan document**
to `plan.json` outside the checkout. Check the proposed paths and commands
before running the following approval step.

```sh
approval=$(jq -ce --arg id "$unit" --arg sha "$base" --arg session "$SESSION_ID" '
  select(.status=="ready" and .work_unit_id==$id and .base_sha==$sha and
    .repository_id=="defra-migration-repository" and .attempt==1)
  | {work_unit_id,plan_id,repository_id,base_sha,owned_files,attempt,
     branch:("migration/"+($id|split(":")[1])),adapter:"git_worktree",
     handoff_id:$id,caused_by_correlation:$id,reply_session_id:$session,status:"approved"}
' plan.json) &&
gents utils data document create DefraMigrationApproval --home "$GENTS_HOME" --json "$approval"
```

An approval triggers workspace creation. The writer checks the request, plan
and approval before work, and records `DefraMigrationImplementation`. The
reviewer reads the sealed writer workspace and emits `DefraMigrationReview`.
Match its receipt ID, seal hash, base SHA and changed paths to the host's
writer receipt before using the diff. The writer's sealed changes are
identified by the pinned base and seal. Apply them manually to that base
after checking the recorded test outcomes, deployment and recovery steps.
Require a fresh review if the base or sealed changes differ. Reject a missing
or mismatched receipt, failed tests or unverified semantics. A failed
workspace callback is visible in the host's callback
records. Use a new reviewed attempt for repairs. There is no automatic
merge, application deployment, or access to installed users' data.

## Run the Swift example locally

This standalone rehearsal requires macOS, Python 3.9+, Swift 5.9+ and
system SQLite. Run from this pack's directory. The operator can run it
without an inference profile. It uses a separate file-based approval for
a disposable copy of the app. Its JSON plan is independent of Gents records.

Download the lean [DefraDB 0.20.0 archives](https://github.com/sourcenetwork/defradb.rs/releases/tag/v0.20.0)
into a local cache. Use the matching Darwin architecture and the iOS
XCFramework. The staging helper checks the pinned SHA-256 digests and
copies only the required files into an ignored Vendor directory.

```sh
work=$(mktemp -d)
python3 scripts/migrate.py example "$work/app"
python3 scripts/stage_ffi.py "$work/app" "$CACHE" --ios
python3 scripts/migrate.py plan "$work/app" --out "$work/plan.json"
cat "$work/plan.json"
```

Set `APPROVED_SHA256` to the digest printed by the plan command **after
reviewing it**. The digest detects drift. Keep the plan and reports in a
trusted directory. Use a fresh workspace if any step fails.

```sh
python3 scripts/migrate.py rewrite "$work/app" --plan "$work/plan.json" \
  --approve "$APPROVED_SHA256" --run-tests
python3 scripts/migrate.py upgrade "$work/app" --plan "$work/plan.json" \
  --approve "$APPROVED_SHA256" --run-tests
```

The first command runs the unchanged XCTest suite on SQLite, then switches
the AppStore binding to DefraDB and runs the tests again. The second checks
the rewrite evidence and reruns the suite before adding the on-device upgrade.
Both commands record test output digests, duration, file hashes and edits in
reports beside the plan. Review console logs locally for sensitive values.

The scanner reports lexical candidates, including false positives. Dynamic
queries and generated files require inspection. Its exclusions are listed
in the plan. It never executes source during planning. The automatic profile
requires the supplied SwiftPM manifest, CSQLite shim, store and model files.
Other projects should use the native planning and review workflow above.

## Upgrade and recovery

The example maps SQLite tasks to MigratedTask documents with a unique
legacyId. DefraDB document IDs remain separate. The store preserves signed
64-bit IDs, nullable notes, ordered reads, replacement and deletion. SQLite
remains available for reading legacy installations. New installations write
to DefraDB directly.

At startup, serialize upgrades and hold a stable SQLite transaction. Check
the schema and source digest, copy records by stable ID and checkpoint after
each write. A restart can repeat the last upsert. Compare counts and values
before publishing the completion marker. Keep the original database.
Run the upgrade off the UI thread and prevent older app processes from
writing after cutover. Ensure sufficient space for both databases.

Before cutover the preserved SQLite database remains authoritative. On
failure investigate the checkpoint and retain both stores. After cutover
never switch to the old file automatically. Export or reconcile subsequent
DefraDB writes before any downgrade. Back up and restore the marker and
destination together. This pilot covers a single local writer and one
SQLite schema version. Qualify other versions, encrypted stores, additional
tables, references, custom collations and concurrent writers separately.

## Permissions and governance

Keep synchronization disabled until owners, identities, signing keys and
read/write rules have been reviewed. For applications with existing users,
record the source of each ownership mapping. Require explicit approval
before adding document access rules, Vera policy verification or replication.
Test allowed and denied access, revocation, restart and offline behavior
for each actor. Block release if a source guarantee cannot be preserved.
The task example demonstrates local storage conversion only.

## Tests

```sh
python3 -B scripts/test_migrate.py
# In the packs repository root
make test-defra_migration
make proofs
```

After upgrading, run the package on an installed iOS simulator from the
generated app directory with `xcodebuild -scheme Tasks -destination
'platform=iOS Simulator,id=<simulator-udid>' -parallel-testing-enabled NO test`.
The tests use fresh temporary directories. The proof models cover approval,
copy ordering, interruption and cutover under the stated two-row bound.

## Review an unfamiliar app

Run `python3 -B scripts/migrate.py plan APP --out /outside/app-plan.json` on
a clean source copy. Inspect `schema_files` and `review_topics` alongside
the detected build and test commands. These are source matches. Resolve
dynamic queries, constraints, transaction scopes, encryption and driver
bindings by hand before approving a rewrite. Never run discovered commands
without inspecting them first.

* [Flaskr rehearsal](fixtures/flaskr/README.md) covers a separate Python
  application with an explicit adapter and its upstream tests.
* [Ownership rehearsal](governance.md) exercises a proposed policy with
  disposable identities. Replication stays off.

## Verify the reviewed tree

Export one record each from the trusted home into a single JSON object
outside the checkout. Use keys `request`, `plan`, `approval`, `implementation`,
`receipt` (the writer's WorkspaceReceipt) and `review` for the corresponding
documents. Keep JSON-encoded path fields as strings. Verify the origin of
the records independently. The script checks consistency, not authenticity.

Run this while the sealed Git workspace still holds the tree object.

```sh
python3 -B scripts/test_handoff.py
python3 -B scripts/handoff.py "$WORKSPACE" "$RECORDS" > "$REPORT"
```

On success, check the printed evidence against the actual logs, including
skipped checks, deployment risks and rollback instructions. Stop on any
unverified requirement. In the writer repository inspect the **two printed
object IDs** with `git diff --no-renames BASE TREE --`. Never substitute the
live working directory. To integrate manually, export that exact diff with
`git diff --binary --full-index --no-ext-diff --no-textconv --no-renames BASE TREE --`
to a new private patch file. In a separate clean checkout at BASE, run
`git apply --check --index PATCH`, then `git apply --index PATCH` if approved.
Require `git write-tree` to equal TREE before testing and committing. A
different base or tree requires another review. Retain the old application
and unchanged source until cutover has been verified.
