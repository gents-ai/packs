# Ingest

Your agent needs a dataset, not a web page: a satellite catalogue, a radio
licence register, every pull request of a repository. A web fetch gives it one
truncated blob of text. Ingest gives it a typed DefraDB collection it can
filter, sort and count, built from the data with no schema written by anyone.

```mermaid
flowchart LR
    subgraph web["Web"]
        source["Structured data"]
    end
    subgraph defradb["DefraDB"]
        stored["Structured data"]
    end
    source -- HTTP --> stored
    style web stroke-dasharray: 6 4, fill: none
    style defradb stroke-dasharray: 6 4, fill: none
```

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

## Requirements and edges

What the pack is for, and where its edges are. Every "no" below is a
decision, with its reason and what to do instead.

### Functional requirements

What the pack does.

| # | The pack must | Status |
| --- | --- | --- |
| F1 | Download the file at an http or https URL into the node's ingest folder | Met |
| F2 | Download every page of a list that pages with `Link: rel="next"`, as one file | Met |
| F3 | Read rows from a JSON array, a JSON object wrapping one array, NDJSON, CSV and TSV | Met |
| F4 | Work out a type for every column and a key for the rows from the rows alone, with no schema supplied | Met |
| F5 | Create a collection of that type and store one document per row in it, under a unique index | Met |
| F6 | Record, for every dataset, its source URL, its file's SHA-256, and the structure that was inferred | Met |
| F7 | Continue an interrupted download, and continue an interrupted load from where it stopped | Met, except across a worker restart: see Fetching |
| F8 | Refresh a stored dataset when its source changes | Not met, on purpose: see Updating |
| F9 | Let the caller choose which columns to keep, or add derived ones | Not met, on purpose: see Structure |

### Non-functional requirements

How well, how safely, and within what.

| # | Quality | The pack must | Status |
| --- | --- | --- | --- |
| N1 | Size | Take a file of any size: bounded by disk and `max_mib`, with no stage holding the whole file in memory | Met for fetch and read (an 8 MiB window). The profile keeps per-column statistics, not rows |
| N2 | Network safety | Reach public addresses only, on every hop, and send no credentials the operator did not set | Met |
| N3 | Isolation | Parse untrusted content only inside the sandbox; the worker moves bytes and interprets none, except to split a paged list into rows | Met |
| N4 | Idempotence | Write nothing twice when a fetch or a batch is repeated | Met |
| N5 | Replication | Keep every stored document small enough to sync between nodes: a row is at most 1 MiB, against a 16 MiB transport limit | Met |
| N6 | Compatibility | Run on a stock gents runtime with no change to gents, and a worker that needs only `python3` | Met |
| N7 | Throughput | Load millions of rows in reasonable time | Not met: about 140 rows a second on the node, and 3,200 rows a `script` call. See Loading |
| N8 | Correctness of types | Give a column a type only if every value in the file fits it | Met: no sampling. The cost is in Structure |

### Fetching

| Edge | What happens | Decision |
| --- | --- | --- |
| The server ignores range requests | A cut transfer starts over from the first byte | Handled |
| The worker or runtime restarts mid-download | The partial file is discarded; the fetch must be asked for again | Accepted. Fetch state lives in the worker's memory to keep it small, and a download can be repeated |
| The API pages by a token in the body, or by offset parameters | Only the first page is fetched | Not done. Following these needs knowledge of each API. Ask for one page that holds everything (`$top=10000`), or ingest another way |
| A rate limit that states its wait (`Retry-After`, a reset time) | Waited out, up to about an hour a pause | Handled |
| A refusal that states no wait (a bare 403) | The fetch fails | On purpose. Without a stated wait, a limit cannot be told from a refusal, and retrying a refusal is abuse |
| The source needs a login, cookies or OAuth | Not possible | On purpose. Only headers the operator set per host are sent; the worker holds no session and runs no login |
| The URL resolves to an internal address | Refused, on every hop | On purpose. The operator can admit one host with `--allow-host` |
| The same URL is fetched again | Downloaded in full again; an unchanged body lands on the same file and writes no new row | Not done yet. No conditional request, no reuse of a held file: see Updating |
| A compressed answer | gzip is decoded; any other content encoding fails | Handled for gzip |
| An archive (`.zip`, `.tar`) | Saved as it is; `ingest_rows` cannot open it | Not done. Unpack it into the folder first |
| A body over `max_mib` | The fetch fails and nothing is kept | On purpose: no half files |

### Structure

| Edge | What happens | Decision |
| --- | --- | --- |
| XML, spreadsheets, Parquet | Refused | Not done. `data_tables` reads spreadsheets; the rest need a converter first |
| Rows inside a wrapping object | The object's first array is the rows | Handled |
| Rows as an object keyed by id (`{"5": {...}, "6": {...}}`) | Refused | Not done yet; a known shape among open-data APIs |
| A column that mixes kinds | `JSON`, or `String` in CSV and TSV | Handled |
| A timestamp with no time zone, or a date in another style (`1957 Oct 4`) | Stays text | On purpose. Choosing a zone or a format would change what the data says |
| `00123`, `+5` in a text file | Stay text | On purpose: these are codes, not counts |
| No column is unique | Rows are keyed on `ingest_seq`, their position | Handled, with a cost: see Updating |
| The natural key is several columns together | Not detected | Not done. Name one column with `key`, or accept `ingest_seq` |
| The inferred key is not the one you would pick | The first unique column wins | Handled by override: pass `key` |
| The type must hold for a file too large to read in one call | The profile reads every row, with no sampling, inside one call's 900 s and 1 GiB | On purpose. A sampled type can be wrong for a later row; the cost is a ceiling on file size |
| Bytes that are not UTF-8 | Replaced in CSV and TSV; invalid JSON fails | Handled, lossy for text files |
| You want fewer columns, renamed columns or computed ones | Every column found is kept, as named | Not done, on purpose for now. Filter or derive at query time, or with a view |
| Thousands of columns | Untested | Unknown |

### Loading

| Edge | What happens | Decision |
| --- | --- | --- |
| Volume | 100 rows a batch, 3,200 a `script` call; 200,000 rows is about 64 `script` calls | Limited by the host: 100 writes a plugin call, 64 tool calls a script. Not solvable inside the pack |
| A row over 1 MiB once typed, or not ending within 64 MiB | The read fails and names the row | On purpose: a batch has to pass through the caller |
| The same batch is written twice, or two agents load one dataset | Stored keys are left alone | Handled; the second load is wasted work, not corruption |
| A load stops partway | The collection holds a prefix of the file | Nothing marks a load finished. It is complete when the collection's count equals `IngestDataset.rows` |
| The agent cannot install packs or has no shell | It cannot create the dataset's collection | A host rule: a plugin writes only to collections its own pack declares. Such an agent can fetch and profile, not load |

### Updating

| Edge | What happens | Decision |
| --- | --- | --- |
| The source changed and you ingest under the same `dataset_id` | New keys are added. Changed rows keep their old values, removed rows stay, and the dataset's record still describes the first file | Not supported, on purpose for now. The writer only inserts. Use a new `dataset_id` for each version: a snapshot, stored whole |
| The same, for a dataset keyed on `ingest_seq` | Wrong: one row inserted upstream shifts every later row onto a taken position | Never reload these in place. Snapshot only |
| You want to know whether the source changed | Fetch it and compare `sha256` with the last `IngestFile` | Not done: no conditional request, and no record of a fetch that found nothing new |
| Rows removed upstream | Not noticed | Not done. A refresh would flag them, not delete them: a deleted row that reappears unchanged cannot be inserted again |
| Old snapshots and old files | Kept until someone removes them | Not done: no retention. Remove a dataset's pack and delete its file by hand |

### Operating

| Edge | What happens | Decision |
| --- | --- | --- |
| Another node syncs the collections | It gets every row and record, not the raw file | On purpose. Rows are the product; the file is a cache on the node that fetched it |
| `python3` is missing | `ingest_fetch` says the worker did not start; `ingest_rows` still works on files already there | Handled |
| Many downloads at once | Four run together; a fifth is refused until one ends | On purpose |

## Tests

`make test-ingest` runs the pack suite. The worker has its own:

```sh
cd packs/experimental/ingest/worker && python3 -m unittest discover -s tests
```
