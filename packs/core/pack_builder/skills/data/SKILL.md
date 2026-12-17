# Gents Data & Imports (`gents::data`)

DefraDB is what you build apps from. Reach for collections, datastore tools, and views before writing custom code. Reference syntax with `db help schema` and `config help datastore`.

## Query and mutate syntax

- `db` query/mutate pass `options.collection` (never in `argv`): `{argv: ["query", "find"], options: {collection, fields: [...]}}`. Explicit `options.fields: [...]` is required on `find`/`search`/`explain` (no `"*"`; discover with `["query", "fields"]`). Mutate previews `["mutate", "preview", "create"|"update"|"delete"]`, then applies `next_call.args` with its `digest`.

## DefraDB features

| Need | Feature | `db help schema` topic |
| --- | --- | --- |
| Key lookup / deduplication | Ordered and unique indexes (`@index(unique: true)`) | `indexes` |
| Linked records | Relationships | `relationships` |
| Text or vector search | `@fulltext` (`db query search`), embeddings | `indexes fulltext`, `embeddings` |
| Computed results / rollups | Virtual views (`@materialized(if: false)`, inherits source ACP), `@downsample` (unprotected sources only) | `views`, `collections downsample` |
| Schema migrations & lens-backed views | In-process lenses (`config help source lens`), `collection update options.migration` — load `gents::source` | `collection update`, `views` |
| Defaults, merge rules, ACP | `@default`, `@crdt`, `@immutable`, `@branchable`, `@policy` | `fields`, `collections` |

## Shape each collection

- **External copy** (tickets, orders): one document per entity, keyed by a stable external ID with `@index(unique: true)` for idempotent writes.
- **Event / activity** (moves, payments): append-only log; derive current state on read rather than letting multiple writers overwrite one non-CRDT field.
- **Scalar choices:** nullable scalars (`String`, `Int`, `Boolean`, `Float`, `DateTime`) are the DefraDB default. Use `!` only when non-null is specifically part of the contract, because `!` changes the collection's wire schema. Store timestamps as UTC `DateTime` and derive counts, ages, and flags on read.
- **Readers & triggers:** index filter/sort keys, plan for bounded query pages, and put every trigger filter field directly on the firing document (filters see only that document).

## Repeatable imports and verification

- **Idempotent writes:** upsert by stable unique key. On import changes, verify that re-running preserves affected keys, values, and side effects rather than only counting rows.
- **Validate before writing:** check required columns and parse types first; on malformed input, write nothing, preserve existing data, and report why. Log one run document (source, time, counts, status) and notify via mailbox on failures.
- **Proportional verification:** verify affected filters and sort order on schema or query changes, and delete any synthetic test documents before finishing unless the user asked to keep sample data. Skip synthetic writes on read-only tasks or watched collections that would fire triggers. Because DefraDB derives content-addressed `_docID`s from field values, never reuse real or example payloads for synthetic rows you plan to delete, and prefer `mutate update` over delete-and-recreate (identical re-inserts fail permanently with `DOCUMENT_DELETED`).
