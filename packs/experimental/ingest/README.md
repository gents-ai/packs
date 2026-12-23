# Ingest

Your agent needs a dataset, not a web page: a satellite catalogue, a radio
licence register, every pull request of a repository. A web fetch gives it one
truncated blob of text. Ingest gives it a typed DefraDB collection it can
filter, sort and count, built from the data with no schema written by anyone.

```
"Ingest https://db.satnogs.org/api/transmitters/?format=json as
 satnogs-transmitters, then list the live transmitters between 435 and 438 MHz."
```

On a node with this pack, that request ends with a `SatnogsTransmitters`
collection of 5,224 documents, keyed on `uuid`, where `downlink_low` is an
`Int`, `alive` a `Boolean` and `updated` a `DateTime`, and with this answered
in under a second:

```json
{"argv": ["query", "find"], "options": {
  "collection": "SatnogsTransmitters",
  "fields": ["description", "mode", "downlink_low", "norad_cat_id"],
  "filter": {"alive": {"_eq": true}, "downlink_low": {"_ge": 435000000, "_le": 438000000}},
  "order": [{"downlink_low": "ASC"}], "limit": 5}}
```

## When to reach for it

| You have | Ingest does |
| --- | --- |
| A file too big to fetch as a page (the host stops a plugin's fetch at 1 MiB) | Downloads any size to disk through its own worker, resuming if cut off |
| An API that answers a page at a time (GitHub, GitLab) | Follows `rel="next"` to the last page and keeps the whole list |
| A source that rate-limits | Waits out the limit and carries on |
| JSON, NDJSON, CSV or TSV with no schema | Works out a type per column and a key, from every row |
| Rows wrapped in an object, comment lines, `-` for "no value" | Reads through them |
| Numbers you want to compare and dates you want to order | Stores them as `Int`, `Float`, `DateTime`, not text |

It is not for prose. A PDF, an HTML page or a document belongs to `ocr` or
`web`. Ingest still helps there as a downloader: `ingest_fetch` leaves the file
in a folder those packs can read.

## What an ingest looks like

Four steps, which the agent runs itself. The run above took about a minute.

1. **Fetch.** `ingest_fetch` with the URL. The worker saves the body in the
   ingest folder under its SHA-256 and the call returns `file.path`.
2. **Profile.** `ingest_rows` with `op: "profile"`, the path and a
   `dataset_id`. It reads every row and returns the collection name, the key,
   the type of every column, and the files of a small pack for this dataset.
3. **Install that pack.** The agent writes the files to a folder, runs
   `gents config pack build`, installs the result with `--grant-authority`,
   and wires it to itself with `config pack wire <pack name>`. The collection
   and a writer plugin for it now exist.
4. **Load.** In one `script` call the agent loops: `ingest_rows` with
   `op: "read"` returns up to 100 typed rows and a cursor; the writer inserts
   them; repeat until `done`.

Step 3 exists because a plugin may write only to collections its own pack
declares. The dataset's pack is how a collection nobody planned for gets a
writer.

Three things every caller should know, each learned from a real run:

- **Wire after install.** `install --wire` records the writer but it is not
  callable until `config pack wire`, and then only from the next top-level
  call.
- **Parse the script's input.** `script` hands `input` over as a JSON string.
  Read a cursor from it unparsed and it is undefined, and the loop starts
  again from the first row.
- **32 batches per script call.** A `script` call makes at most 64 tool calls,
  and a batch is two. That is 3,200 rows; return the cursor and call again for
  more.

A repeated batch does no harm: rows carry their position in the file, and the
writer leaves an already-stored key alone.

## What you can ask afterwards

Everything is an ordinary collection, so the `db` tool, GraphQL and views all
work on it. The dataset's own record says what was inferred:

```json
{"argv": ["query", "find"], "options": {"collection": "IngestDataset",
  "fields": ["dataset_id", "collection", "key", "rows", "fields", "sdl", "file_sha256"],
  "filter": {"dataset_id": {"_eq": "satnogs-transmitters"}}}}
```

| Collection | One per | Holds |
| --- | --- | --- |
| `IngestFile` | download | where it came from, its SHA-256, size and pages, and where it sits on disk |
| `IngestDataset` | ingested file | the collection, the key, the row count, every column's type, the type as SDL |
| the dataset's own | row | a typed column per field, and `ingest_seq`, its position in the file |

So a number in an answer traces back: row, to dataset, to the file's hash, to
the URL it was fetched from. The documents sync between nodes like any others;
the raw file stays on the node that fetched it.

## How the structure is decided

For each column, the first rule every value satisfies:

| Every value is | Column type |
| --- | --- |
| true or false | `Boolean` |
| a whole number | `Int` |
| a number, some with decimals | `Float` |
| a timestamp with a time zone (`2026-12-22T22:35:14Z`) | `DateTime` |
| text | `String` |
| an array, or a mix of kinds | `JSON` (`String` in CSV and TSV) |

- **Missing values.** Empty values and empty arrays are no value. So are
  markers such as `-`, `N/A` and `null`, in a column whose other values are
  all numbers or booleans.
- **Text files.** A CSV value is read for what it spells: `461000000` is a
  whole number, while `00123` and `+5` stay text.
- **Nested objects** open into a column per leaf, `user.login` becoming
  `user_login`, two levels deep unless `max_depth` says otherwise. Deeper
  objects and all arrays are kept whole as JSON.
- **The key** is the first `Int` or `String` column present in every row and
  never repeated, preferring one named `id`, then one ending in `id`. It gets
  the unique index. A file with no such column is keyed on `ingest_seq`.

The caller can override the collection name, the key and the depth. Tried on
five live sources, this typed 79 of 89 columns of Finland's transmitter
register and 18 of 43 of Ofcom's licence register with no hints.

## Setting it up on a node

1. Install the pack with `--grant-authority`: `ingest_fetch` starts a worker
   process and talks to it over loopback.
2. Put `python3` on the runtime's `PATH`. The worker uses only the standard
   library.
3. Choose the ingest folder: set `GENTS_INGEST_DIR` in the runtime's
   environment (default `~/gents-ingest`) and allow it for plugins with
   `gents config pack plugin dirs add <folder>`.
4. Wire both tools into the agent:
   `gents config pack wire gents/ingest_fetch --agent <agent>`, and the same
   for `gents/ingest_rows`. The agent also needs `script`, a shell, and the
   right to install packs.
5. Optional, for a source that wants a token: `GENTS_INGEST_HEADERS` is JSON
   naming headers per host, sent to that host over HTTPS only:
   `{"api.github.com": {"Authorization": "Bearer ..."}}`.

The worker reaches public addresses only. Every hop, redirects included, is
refused if its host resolves to an internal address, and the connection goes
to the address that was checked.

## Reference

**`ingest_fetch`** takes `url`, optionally `max_mib` (default 2048), or
`fetch_id` to keep waiting on a download a previous call left running. It
answers `status: "ok"` with `file`, `"fetching"` with a `fetch_id`, or
`"failed"` with the reason.

**`ingest_rows`, `op: "profile"`** takes `path` (or a folder in `path` and
`file`), `dataset_id`, and optionally `format` (`auto`, `json`, `ndjson`,
`csv`, `tsv`), `collection`, `key`, `max_depth` (1 to 6, default 2) and
`file_sha256`. It returns `dataset` and `pack.files`.

**`ingest_rows`, `op: "read"`** takes `path`, `dataset_id`, and optionally
`cursor` and `limit` (up to 100). It returns `rows`, `rows_read`,
`rows_total`, `done` and `next.cursor`.

## Limits

- **Volume.** 100 rows a batch and 3,200 a `script` call. A register of
  200,000 rows is about 64 `script` calls; a million-row file is not
  practical yet.
- **Dates.** A timestamp without a time zone, or in another style, stays text.
- **Row size.** A row may be 1 MiB once typed, and must end within 64 MiB of
  where it starts.
- **A changed file.** A row with a new field or a value of another type fails
  the read and names the row. Profile again under a new `dataset_id`.
- **New versions.** Re-ingesting under the same `dataset_id` adds nothing to
  rows already stored. A new version of a source is a new dataset.

## Tests

`make test-ingest` runs the pack suite. The worker has its own:

```sh
cd packs/experimental/ingest/worker && python3 -m unittest discover -s tests
```
