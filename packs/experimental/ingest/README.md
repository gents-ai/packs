# Ingest

Structured data ingestion. Download a file of any size, work out its structure
from the data, and file its rows in a typed DefraDB collection made for it.

No schema is written by hand. `ingest_rows` reads every row, decides a type for
each column and a key for the rows, and returns a small pack that declares the
collection and a plugin to write into it.

## The steps

1. **Fetch.** `ingest_fetch` asks the pack's download worker for a URL. The
   worker streams the body into the ingest folder and names it by its SHA-256.
2. **Profile.** `ingest_rows` with `op: "profile"` reads the whole file and
   returns the dataset's structure and the files of a pack for it.
3. **Install the dataset pack.** Write those files to a folder, then run
   `gents config pack build` and `gents config pack install --grant-authority`
   on it. That creates the typed collection and the dataset's writer plugin.
4. **Read and write, repeated.** `ingest_rows` with `op: "read"` returns up to
   100 typed rows and a cursor. Pass the rows unchanged to the writer. Repeat
   with the cursor until `done`.

A plugin can write only to collections its own pack declares, which is why each
dataset gets a pack of its own. An agent with a shell can run step 3 itself.

## Setting it up

- Install with `--grant-authority`. `ingest_fetch` starts a worker process and
  reaches it over loopback HTTP; `ingest_rows` asks for nothing but a bound
  folder.
- The worker needs `python3` on the runtime's `PATH`. It uses the standard
  library only.
- Set `GENTS_INGEST_DIR` in the runtime's environment to the folder downloads
  go to (default `~/gents-ingest`), and allow that folder for plugins:
  `gents config pack plugin dirs add <folder>`.
- Optional: `GENTS_INGEST_HEADERS` holds headers the worker sends to a named
  host over HTTPS, as JSON, for a source that needs a token:
  `{"api.github.com": {"Authorization": "Bearer ..."}}`.
- Wire the two plugins into the agent that will use them:
  `gents config pack wire gents/ingest_fetch --agent <agent>`, and the same
  for `gents/ingest_rows`. Wire each dataset's writer the same way after
  installing its pack.

## `ingest_fetch`

| Input | Meaning |
| --- | --- |
| `url` | The http or https URL to download |
| `max_mib` | Largest body to accept; default 2048 |
| `fetch_id` | Continue waiting on a download a previous call left running |

It answers `status: "ok"` with `file` (`path`, `name`, `bytes`, `sha256`,
`pages`, `content_type`, `final_url`, `fetched_at`) and writes one `IngestFile`
row; `status: "fetching"` with a `fetch_id` when the download outlasts the call;
or `status: "failed"` with the reason.

What the worker does:

- **Any size.** The body goes to disk as it arrives. A transfer that is cut off
  resumes with a range request where the server allows one, and starts over
  where it does not.
- **Paged lists.** A JSON answer that names a next page
  (`Link: <...>; rel="next"`, as GitHub and GitLab send) is followed to the last
  page on the same host. All rows are written, one per line, as a single NDJSON
  file.
- **Rate limits.** A 403 or 429 that names a wait is waited out, up to about an
  hour at a time; the `fetching` answer says what it is waiting for.
- **Public addresses only.** Every hop, redirects included, is refused if its
  host resolves to an internal address, and the connection goes to the address
  that was checked. `--allow-host HOST:PORT` on the worker admits one on
  purpose.
- **No credentials** except the headers the operator set for a host.

## `ingest_rows`

Reads a JSON array, a JSON object that wraps one array of rows, NDJSON, CSV or
TSV. `path` names the file, or a folder with `file` naming the file inside it;
only folders the operator allowed for plugins can be read.

### `op: "profile"`

| Input | Meaning |
| --- | --- |
| `dataset_id` | The dataset's name; use a new one for each file or version |
| `format` | `auto` (by extension), `json`, `ndjson`, `csv` or `tsv` |
| `collection` | The collection to create; default is the id in capitals, `starlink-gp` to `StarlinkGp` |
| `key` | The field that identifies a row; default is chosen as below |
| `max_depth` | Levels of nested objects that become columns; default 2 |
| `file_sha256` | `file.sha256` from the fetch, recorded on the dataset |

It returns `dataset` (collection, key, rows, the field table, the type as SDL,
the writer's name) and `pack.files`, and writes the `IngestDataset` row.

How a column gets its type, first rule that every value satisfies:

| Every value is | Type |
| --- | --- |
| true or false | `Boolean` |
| a whole number | `Int` |
| a number, some with decimals | `Float` |
| a timestamp with a time zone (`2026-12-22T22:35:14Z`) | `DateTime` |
| text | `String` |
| an array, or a mix of kinds | `JSON` (`String` in CSV and TSV) |

Before that, empty values and empty arrays count as no value, and so do markers
such as `-`, `N/A` and `null` in a column whose other values are all numbers or
booleans. The field table records those markers as the column's `null_values`.

In CSV and TSV every value arrives as text and is read for what it spells:
`461000000` is a whole number, `00123` and `+5` stay text. A header line that
starts with `#` and one-field `#` comment lines are understood, and padded
values are trimmed.

Nested objects are opened into one column per leaf, named by the path
(`user.login` becomes `user_login`), down to `max_depth` levels; anything
deeper, and every array, is kept whole as JSON.

The key is the first `Int` or `String` column present in every row and never
repeated, preferring one named `id` and then one whose name ends in `id`. It
carries the collection's unique index. With no such column, the row's position
(`ingest_seq`) does. Rows always carry `ingest_seq`.

### `op: "read"`

| Input | Meaning |
| --- | --- |
| `dataset_id` | The profiled dataset |
| `cursor` | `next.cursor` of the previous read |
| `limit` | Most rows to return; default and maximum 100 |
| `schema` | The dataset's `fields`, when the host offers no data access to look them up |

It returns `rows`, `rows_read`, `rows_total`, `done` and `next.cursor`. A batch
also stops at about 1 MiB. Reading the same cursor twice returns the same rows,
and the writer leaves an already-stored key alone, so a repeated batch writes
nothing twice.

A row that no longer fits the profiled schema (a new field, a value of another
type) fails the read and names the row and field. Profile the file again under
a new `dataset_id`.

## What is stored

| Collection | One per | Holds |
| --- | --- | --- |
| `IngestFile` | download | url, final_url, sha256, bytes, pages, content_type, path, fetched_at |
| `IngestDataset` | profiled file | dataset_id, collection, key, rows, format, fields, sdl, writer, file_sha256 |
| the dataset's collection | row | a typed column per field, and `ingest_seq` |

The raw file stays in the ingest folder on the node that fetched it; the
documents sync like any others.

## Limits

- A plugin call writes at most 100 documents, and a `script` call makes at
  most 64 tool calls, so one `script` call moves 32 batches, 3,200 rows. A
  larger file takes several `script` calls, each returning the cursor for the
  next. `script`'s `input` arrives as a JSON string: parse it before reading
  the cursor from it.
- After installing a dataset's pack, wire it to the calling agent with
  `config pack wire <pack name>`; `install --wire` records the plugin but the
  writer is not callable until that. It appears on the agent's next top-level
  call.
- Dates without a time zone, and dates in other styles, stay text.
- One row may be at most 1 MiB once typed, and must end within 64 MiB of where
  it starts.
- The profile reads the whole file in one call, within the plugin's 900 s and
  1 GiB of memory.

## Tests

`make test-ingest` runs the pack suite. The worker has its own:

```sh
cd packs/experimental/ingest/worker && python3 -m unittest discover -s tests
```
