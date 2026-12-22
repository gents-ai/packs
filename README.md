# Gents packs

The official Gents packs. Every pack here publishes under the `gents`
namespace, with its tests inside it, and lives in one of two tiers:

- `packs/core/<name>/`: the general packs most homes install (web research,
  scripting, workflows, charts, tables, documents and images);
- `packs/experimental/<name>/`: packs for one workflow or still settling.

The tier is where a pack lives in this repository, not part of its
coordinate: `packs/core/web` and `packs/experimental/docs` publish as
`gents/web` and `gents/docs`. A core pack depends only on core packs.
[`proofs/`](#proofs) holds the Lean 4 models and TLA+ specs of what the packs
rely on.

A pack distributes behaviors, tasks, datastore tools, schemas, prompts and
supporting assets. It may contain a workflow (a job plugin), a document-driven
worked scenario, or reusable assets alone.

```sh
gents config pack list
gents config pack show code_review
gents config pack install code_review --home <initialized-home>
gents config pack wire gents/review_changes --agent <agent> --targets-from gents/code_review --home <home>
gents config pack install charts --home <home>
gents config pack remove charts --home <home>
gents config pack prune charts
gents config pack scenario run security_scan --http-port 19191 --keep-home
```

## What a pack is made of

A pack directory holds `manifest.json` and the assets that manifest declares.
Nothing that is not declared travels, so the manifest is the whole description
of the pack, and the pack's digest is computed over exactly what it declares.

```json
{
  "manifest_version": 1,
  "name": "shipping_plugins",
  "namespace": "acme",
  "version": "0.1.0",
  "description": "What this pack is for",
  "authors": ["you"],
  "tags": ["plugins"],
  "assets": ["README.md", "plugins/format_check.afb"],
  "plugins": [
    {
      "name": "format_check",
      "description": "What the model is told this does",
      "artifact": "plugins/format_check.afb",
      "source": "plugins/format_check",
      "language": "rust",
      "input_schema": { "type": "object", "properties": {} },
      "manifold": { "fs": { "ReadOnly": ["/workspace"] }, "net": "None" }
    }
  ]
}
```

`namespace` is the registry namespace this pack publishes under, and the
other half of its coordinate (`acme/shipping_plugins`). It is optional and
`gents` when absent, so a first-party pack does not repeat it. A pack's
plugins install under the pack's namespace, so two packs from different
namespaces may each carry a `format_check` without one replacing the other.
Within one namespace, a plugin record is owned by the pack coordinate that
installed it: installing a same-named plugin from a different pack is
refused, naming both packs, and only that pack's own reinstall or update
replaces its record. `gents config pack remove` releases only what its own
coordinate owns.

A manifest has no `kind`: what a pack installs is what it declares. `config`
names the `pack_config.json` whose documents it installs, `plugins` the
capabilities it ships, and a pack with neither materializes its assets alone.
A desktop page is a document like any other: an entry of `pages` in
`pack_config.json` (`page_id`, `display_name`, `module`, `css`, `data`),
installed as a `Page`; a manifest has no `ux` list. A pack with plugins and no
`config` installs no documents of its own: it exists to ship capabilities. Its
plugins land in the same store `gents config pack plugin install` uses, one store per home, so
they are callable by name whichever pack put them there and one pack can
build on another's capabilities instead of vendoring a copy.

## Plugins

A plugin is a complete Afterburner `.afb`: publishable and installable on its
own, and also carried inside a pack as one of its declared assets. It is the
one artifact every language Afterburner compiles down to, since some of them
(Python to an emscripten-pyodide bundle, for instance) have no bare-`.wasm`
form to ship instead, and only Afterburner's own runtime knows how to
dispatch every one of those shapes.

An admitted plugin can be called directly (`gents config pack plugin run`), as a job
(a workflow the host drives step by step), or by a model as an ordinary tool. Its bytes sit in a content-addressed
store separate from the per-name record, so installing a second version never
disturbs the first; `gents config pack remove` releases a digest's bytes once no
installed record anywhere in the home references it any more, and keeps them
otherwise. A plugin declares:

- `artifact`, the compiled `.afb` inside the pack, under `plugins/`. It must
  also appear in `assets`, so the pack's own digest covers it and nothing can
  be swapped underneath the name it was admitted under.
- `source`, optionally, where the artifact is built from. `gents config pack build`
  compiles it through Afterburner, whatever language `language` names. The
  builder stages each declared source tree as a standalone plugin directory;
  a shared Rust implementation can select its entrypoint at build time from
  the generated package name.
- `language`, the source language `source` is written in: `rust`, `go`,
  `c`, `cpp`, `python`, `ruby`, `js`, or `ts` (see
  `afterburner::cli::compile::lang::SourceLang` for the exact accepted
  spellings). Required even for a plugin that ships only a compiled artifact.
  Every one of them compiles, and every one of them runs under the bounds a
  call applies. What decides that is the compiled artifact, not the language
  name: whether a given `.afb` can be run with `stdin`, fuel, memory, a wall
  clock and its manifold grants all enforced is asked of Afterburner itself
  at admission, and a plugin that cannot be is refused by name rather than
  run with a bound silently missing.
- `input_schema`, which is what a model is shown.
- `manifold`, what the plugin asks the sandbox to allow. Absent means it asks
  for nothing, which is right for a pure transform. At admission the grant
  is narrowed to what the plugin declared and to Gents' fixed ceiling. The
  host can mediate outbound HTTP when a plugin declares `OutboundHttp`; plugins
  do not receive guest sockets or arbitrary TCP access. Filesystem and
  environment access are separately granted, and child processes are disabled.
  A plugin may not listen on a port: a pack's plugins are called, never served.

The call ABI is deliberately narrow: canonical JSON arguments arrive on
standard input, one JSON value is written to standard output, and standard
error is diagnostics.

## Building and publishing

```sh
gents config pack build packs/shipping_plugins                # compile the plugins, write one .pack
gents config pack verify acme.shipping_plugins-0.1.0.pack     # check it against its digest
gents config pack publish acme.shipping_plugins-0.1.0.pack    # push it to the registry
gents config pack install acme/shipping_plugins               # from the registry, anywhere
gents config pack install ./acme.shipping_plugins-0.1.0.pack  # or from the file
gents config pack install sha256:<hex>                        # or from this home's store
```

A plugin is also managed on its own, without a pack around it:

```sh
gents config pack plugin build ./format_check          # compile one .afb
gents config pack plugin publish format_check-0.1.0.afb
gents config pack plugin install acme/format_check
gents config pack plugin list
gents config pack plugin run acme/format_check --input '{"path":"src"}'
gents config pack plugin remove acme/format_check
```

Installing any pack installs the plugins it declares into the same
store `gents config pack plugin install` uses, so a plugin that arrived inside a pack is
runnable by name exactly like one installed alone. A pack with a `config`
installs its plugins the same way a pack without one does, before
writing its own documents. If that later write fails, the
plugin records this install just wrote are restored to what they were
before it, so the pack install is all-or-nothing from the operator's view.

A built pack is one `.pack` file: a gzip-compressed tar any archive tool can
list. Its first entry, `pack.json`, states the format version, the pack digest,
coordinate and version; then come `manifest.json` and every asset the
manifest declares, including each plugin's compiled `.afb`, in the order the
digest is computed over. A pack is named by its digest, `sha256:<hex>`, and a
home keeps the packs it has seen under `packs/store/sha256/`. A path is local
only when written as one (`./dir`, `../dir`, `/abs`, or a `.pack` file); a
bare name means `gents/<name>`. The registry serves
packs only: `gents config pack plugin publish` wraps a plugin in a single-plugin pack, so
a pack that ships plugins is one artifact rather than an archive plus a pile
of modules.

The default registry is `https://registry.dev.gents.xyz`, overridable per
command with `--registry` and by `GENTS_REGISTRY`.

A pack installed from a registry is the same pack as the one built from its
directory: the digest is over the declared contents, never over the container,
so neither the route a pack took nor the compression it arrived under changes
what it is. A download is checked against the digest the registry advertised
before it is opened.

## Installation and execution

Every pack in this repository is distributed through the registry and resolves in this order
for `pack install`, `pack show` and `pack scenario run`: an explicit directory,
`.pack` file or `sha256:<hex>` digest; the pack already installed in the home;
the home's pack store (works offline); then the registry, whose download is kept
in the store. `NAME` means `gents/NAME`, and `NS/NAME@VERSION`
pins a version (`pack update` installs the registry's latest this way).
`pack fetch SPEC --store` fills the store without installing, from a
directory, a `.pack` or the registry, and `pack list` lists it. Document packs
use schema-first desired-state application; installation neither submits
scenario seed documents nor prunes unrelated configuration. Enabled schedules and triggers can execute when their
configuration is applied to a serving node; installation is not a dry run.
Asset-only packs are materialized beneath `<home>/packs/`.
Dependencies are coordinates (`name` or `ns/name`, never a pinned version).
Declared dependencies are installed before the document pack, resolved
like any other pack; pre-store them with `pack fetch --store` to install
offline. This is not an atomic multi-package transaction. Failures remain visible and installs
can be retried through the existing owners.
Only document packs currently declare package dependencies, and those must be
document packs. Asset and plugins dependency lists are rejected; recursive
installation is not silently implied. Installing a document pack adds its coordinate to
each dependency's `required_by`; an install that is already a dependency and
is now also requested directly marks it explicit.

`pack remove` works for every pack. A pack without a `config` writes a file
record at `<home>/pack-installs/<namespace>/<name>.json` on install; remove
checks for that record before ever resolving an owner or opening a node, and
needs only `--home`. Removal releases the cache version (a version carrying
`runs/`, or one this pack never marked, is kept and reported under
`retained`), the plugin records this coordinate still owns, and plugin bytes
and imported archives nothing else references. A document pack is recorded in
a `PackInstallation` and removed in one transaction with its own documents.
Package SDL schemas cannot be dropped by DefraDB and are reported under
`retained`, never silently kept without saying so. Removing a
document pack releases the last non-explicit claim on each of its
dependencies; removing a pack directly while another installed pack still
depends on it is refused, naming the dependents. `pack outdated` and `pack
update` list both node-recorded and file-recorded installs.

Document packs declare named inference slots in `manifest.json`.
Inspect them with `pack show`, then use `pack install --preview` to see the
principal's existing profiles and the effective slot map without writing.
Bind ambiguous installs explicitly with repeated
`--inference-slot name=profile_id`. Only a one-slot/one-usable-profile install
auto-binds. Packs do not author inference backends, profiles, endpoints,
credentials, models, sampling, or execution settings; the bound user profile
remains their sole owner. Packs bind to the target node through existing
identity checks. Review plugin declarations and host authority before
installing untrusted content. External dependency commands are documentation,
never automatically executed.

`pack scenario run`, `init`, and `seed` operate `experiment.json` scenarios. A
source directory can be used while authoring; a name resolves as `pack install`
resolves one. `pack scenario run --with-pack DIR_OR_PACK` admits a directory
or `.pack` to the run's store first, so a dependency resolves offline.
Run artifacts are under the resolved pack's `runs/<job_id>/`.
Repository-specific scenarios still need their documented checkout, tools and
bindings; a pack does not provision a compiler or an external model endpoint.
A scenario's `prepare` steps run a pack plugin (optionally with one
operator-bound read-only directory) and map its output to seed fields.

`manifest.json` is the sole package dependency declaration, including for
scenario runs. `experiment.json` cannot declare another dependency list.

The scenario asset cache of a name-resolved pack is separate from the runtime
home selected with `pack scenario run --home`: it lives under the default Gents
home's `packs/` tree.
The distribution digest covers all declared assets, including documentation.
Filesystem cache names use the hex
portion of the shared `sha256:` digest format. `pack prune <name> [--home <home>]`
removes superseded generated versions with no `runs/`. It takes the exclusive
per-pack cache lock; scenario operations retain a shared lock for their full
lifetime. Versions holding run history and directories without Gents'
ownership marker are retained.
Omit `--home` to prune the same default cache used by named scenario runs; pass
the same explicit `--home` used to install an asset pack when pruning that
cache.

A workflow is a job plugin: `gents config pack wire <ns>/<plugin> --agent <agent>
--targets-from <pack>` gives an agent the tool, the agent calls it with its
`args` and `agent_budget`, and `gents automation job list|show|watch|stop` follow the run.

## Authoring standard

Each `packs/core/<snake_case_name>/manifest.json` or
`packs/experimental/<snake_case_name>/manifest.json` declares:

- `manifest_version`, `name`, `"namespace": "gents"`, semantic `version`, and
  `description`;
- `authors` and `tags`;
- `config`, naming its `pack_config.json`, when it installs documents (no
  `kind`, `ux` or `external_dependencies`; `pack_config.json` has no `node`);
- explicit `assets` and package-name `dependencies`;
- `inference_slots`, with a stable name, description, and the behavior IDs
  assigned to each slot, for every pack that installs behaviors;
- `plugins`, with `job: true` for a workflow plugin, and the caller Tools
  template `pack wire --targets-from` copies.

Use snake_case directories and filenames, except conventional ecosystem names
such as `README.md` and `Cargo.toml`. No old-name aliases are provided. Changing
filesystem handles does not require renaming Task IDs or database collections.
Desired-state roots and export use snake_case collection directories too.
Every authored behavior references its slot as
`gents:inference-slot:<name>`. Do not ship `InferenceBackend`,
`InferenceProfile`, sampling, execution, or retry documents and do not use
endpoint/model environment substitutions as a second inference owner.

Installation stamps `gents:pack:<pack_name>` onto every pack-authored document
whose canonical type has tags, merging it with authored discovery tags. This
tag supports UI filtering and provenance inspection only: references determine
execution and tags grant no deletion or authorization authority. User profiles
and backends referenced by slot bindings are never stamped.

A README must explain purpose, installation, bindings/prerequisites, tool and
workspace authority, inputs/outputs, completion/failure semantics, validation,
and operational history. A workflow's phases must be described in prose.
Check a pack the way an install would, with:

```sh
gents config pack check packs/<tier>/<name>
```

`gents config pack check` reports missing and undeclared files, configuration
errors and event-source filters the schemas reject, each by name, and
writes nothing.

Keep concise run summaries, reviewed outputs and issue links. Never bundle
`runs/`, node homes, credentials, build caches or raw logs. Package embedding
uses declared assets, not recursive discovery of an operator's workspace.
There is no GitHub source.

## Tests

Every pack carries its own suite in `tests/`, declared in its `assets` like
any other file, so nothing skips it. `scripts/test-pack.sh <dir>` runs it:

1. `gents config pack build`, and the built `.pack` verified against its digest;
2. `gents config pack test`: the check an install runs and every plugin's cases
   (`plugins/<name>/tests/*.json`);
3. every `tests/*.json` case, each one expectation:

| Case | Asserts |
| --- | --- |
| `{"install": {"documents": [...], "slots": [...], "dependencies": [...]}}` | installed from its directory into a fresh `gents init` home, the pack binds these inference slots, installs these dependency packs and creates exactly these documents; a reinstall creates nothing new; `gents config pack remove` deletes exactly these |
| `{"install": {"assets": [...]}}` | installed into a fresh home, an assets pack materializes exactly these files; `gents config pack remove` releases them |
| `{"defs": "...", "jq": [{"name": "...", "expr": "..."}]}` | each jq expression is true over one document built once per pack from a single `gents config pack show --config`: `{manifest, config, scenario, assets}`, `assets` mapping every UTF-8 declared asset path to its text; `defs` is a shared prelude of jq definitions |
| `{"eval_case": {"asset": "...", "after": "..."}}` | the first json fence after that heading line of the asset is an eval case `gents utils eval checks --validate-case -` accepts |
| `{"cli_flags": {"command": [...], "flags": [...]}}` | `gents <command> --help` documents every flag |
| `{"runtime": {"repository": ..., "seed": ..., "taken": ..., "expect": [...]}}` | the pack installed into a fresh home and served by `gents runtime server` from a throwaway git repository (the operator ceiling) reaches every expected document state after the seed document is created, with no model involved. `${BASE_SHA}` in a seed field is the repository's commit; `${ATTEMPT}` keeps a re-created seed unique while the runtime starts; `taken` names a row that shows the runtime picked the seed up |
| `{"install": {"plugins": [...]}}` | installed into a fresh home, a plugins pack registers exactly these plugins (`gents config pack plugin list` agrees); a reinstall keeps the same set; `gents config pack remove` releases them |

Every pack with a `config` also passes the built-in checks: it declares
inference slots and authors no inference backend, profile, sampling, execution
or retry documents; no task sets `goal_token_budget`; and every dependency is a
pack directory of this repository with that coordinate, in either tier, which
is built and pre-stored in the install's home. Rust plugins run their own `cargo test` when `cargo` is on
`PATH`. Scenarios (`experiment.json`) need a
model endpoint and run only on request (`gents config pack test --scenario`).

```sh
make test               # every pack
make test-core          # the packs under packs/core
make test-experimental  # the packs under packs/experimental
make test-charts        # one pack, whichever tier holds it
make list               # the packs, by tier
make test GENTS=path/to/gents
```

CI builds the gents CLI from gents `main` (cached per commit), then runs each
pack's suite as its own job, on every push, pull request and daily. A pack
with plugins compiles them to `wasm32-wasip1` in its job, with the compiler
`rust-toolchain.toml` pins. Compiled plugins embed build paths, so a pack's
digest is stable per build machine; the artifact to publish is the one CI
builds. After each push run on master, `.github/workflows/publish.yml`
publishes every pack whose Linux x64 job passed and whose version the
registry does not have yet, and fails when master has a version it could not
publish.

## Proofs

`proofs/` is a Lake package (`packs_proofs`) that requires the Gents proofs
package at a pinned Gents commit (`proofs/lakefile.lean`; the lock is
`proofs/lake-manifest.json`) and follows its conventions
([`crates/gents/proofs/AGENTS.md`](https://github.com/gents-ai/gents/blob/main/crates/gents/proofs/AGENTS.md),
"Downstream repositories").

| Path | Holds |
| --- | --- |
| `proofs/Packs/` | the Lean 4 models, rooted at `Packs`; no `sorry` |
| `proofs/Packs/Conformance/Contracts.lean` | the contract program (`lake exe contracts`): this repository's conformance families, and none of Gents's |
| `proofs/families.schema.json` | every family key with its wire shape, written from the contract program by `make proofs-regen`; never edited |
| `proofs/tla/` | the TLA+ specs and their `MC*` configurations, with the headers [`tla/AGENTS.md`](https://github.com/gents-ai/gents/blob/main/crates/gents/proofs/tla/AGENTS.md) describes |

```sh
make proofs         # lake build, the contract program, tla_check.py check-headers and run --all
make proofs-regen   # rewrite proofs/families.schema.json
```

The TLA+ tools (`tla_check.py`, `run-tlc.sh`) are run from the pinned Gents
checkout Lake fetches under `proofs/.lake/packages/proofs/`; this repository
holds no copy. To move the pin, change the commit in `proofs/lakefile.lean`
and run `lake update proofs` in `proofs/`. CI runs the same checks in its
`Proofs` job.

## Packs

`engineer` lives in
[`gents-ai/engineer/pack/`](https://github.com/gents-ai/engineer/tree/main/pack)
and is not published from this repository.

### Core (`packs/core/`)

| Pack | Purpose |
| --- | --- |
| [charts](packs/core/charts/README.md) | Line, area, bar, scatter, bubble, histogram, box, pie, donut, heatmap and combined charts from rows or CSV and JSON files, as SVG and PNG |
| [data_tables](packs/core/data_tables/README.md) | SQL over CSV, TSV, JSON, NDJSON, Parquet, XLSX and ODS files, a folder of them, or inline rows |
| [dynamic_workflows](packs/core/dynamic_workflows/README.md) | Agent-authored workflows: a JavaScript step function run as a background job under the job policy |
| [image_tools](packs/core/image_tools/README.md) | An Image helper agent and image_tools plugins that show, cut, compare and measure PNG, JPEG, GIF, BMP, TIFF and WebP images: upright model-ready views, tiles, diffs, QR and barcode reading, hashes |
| [inbox](packs/core/inbox/README.md) | Notices an Agent files for people (finished, failed, flag), one per subject, with an Inbox page to acknowledge and dismiss them, and expiry; questions go to the core ask tool, and the page lists the open ones put to the reader |
| [ocr](packs/core/ocr/README.md) | A Document reader agent and an ocr plugin that read PDF, EPUB, Office, OpenDocument, HTML and image files into Markdown, OCR included |
| [pack_builder](packs/core/pack_builder/README.md) | Skills for building, verifying, troubleshooting, and sharing applications, agents, pages, plugins, and packs |
| [script](packs/core/script/README.md) | Sandboxed JavaScript with optional access to the caller's tools |
| [web](packs/core/web/README.md) | Web research and browser interaction: search, extraction and crawl, with managed or user-connected Chrome sessions |

### Experimental (`packs/experimental/`)

| Pack | Purpose |
| --- | --- |
| [change_unit](packs/experimental/change_unit/README.md) | One exact-path repository change in a sealed workspace, reviewed and integrated after acceptance |
| [code_review](packs/experimental/code_review/README.md) | The review-changes workflow: recon, lens scans, verification and triage of a diff as one job |
| [d3_decision](packs/experimental/d3_decision/README.md) | The d3_decision plugin, which asks the D3 decision model typed choice, yes/no and score questions about text or JSON on an operator-owned server and returns its probabilities |
| [defending_code](packs/experimental/defending_code/README.md) | Discovery, verification and patch review |
| [defra_migration](packs/experimental/defra_migration/README.md) | Rewrite SQLite application storage for embedded DefraDB and rehearse the on-device upgrade |
| [docs](packs/experimental/docs/README.md) | Headless document revisions and reviewable agent suggestions |
| [eval_author](packs/experimental/eval_author/README.md) | Drafts an eval definition with the operator (gents utils eval init) |
| [prompt_proposer](packs/experimental/prompt_proposer/README.md) | Rewrites a behavior's instruction from training feedback |
| [repo_maintenance](packs/experimental/repo_maintenance/README.md) | Repository work through reviewed PR |
| [security_scan](packs/experimental/security_scan/README.md) | Whole-codebase discovery and verification |
| [xcode](packs/experimental/xcode/README.md) | macOS Xcode integration over Apple's `xcrun mcpbridge` (builds, Issue Navigator diagnostics, XCTest, SwiftUI Previews, Apple docs) |
