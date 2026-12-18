# Moving Flaskr's storage boundary

[Flaskr](https://github.com/pallets/flask/tree/2c1b30d0503cfb064f1cb252e6614a06915a362a/examples/tutorial)
is the SQLite application in Pallets' Flask 3.1.2 tutorial. See
[the upstream license](license.txt). The rehearsal uses its public test
data. It accepts no customer database.

## Reproduce on macOS

From the pack root, use a disposable Python 3.12 environment with
`Flask==3.1.2` and `pytest==9.2.0`. Follow the [staging instructions](../../README.md)
to obtain the verified Darwin library. Inspect the pinned source, adapter
and patch before running the tests.

```sh
git clone --depth 1 --branch 3.1.2 https://github.com/pallets/flask.git "$work/flask"
export FLASKR_DEFRA_LIBRARY="$work/app/Vendor/DefraMac/libdefra_ffi.dylib"
sh fixtures/flaskr/run.sh "$work/flask"
```

The runner exports the exact revision into scratch space, runs discovery
and the original tests, applies a **handwritten** storage patch, runs the
same test cases and only then rehearses importing data. The patch is
specific to this revision. It changes direct SQL assertions, closed-handle
checks and fixture setup. HTTP checks, routes, templates and test count
stay intact. Initialization ensures the schema instead of clearing data.

## Recorded run

Apple M5 Max, macOS arm64, embedded DefraDB 0.20.0. One local run.

| Check | Result |
| --- | --- |
| Original SQLite suite | 24 passed in 0.22 s |
| Adapted suite | 24 passed in 4.85 s |
| Rehearsal process, including startup | 0.15 s wall, 41,025,536 bytes peak RSS |
| SQLite file before import | 20,480 bytes |
| Target files after an additional write | 12,026 bytes |

The suites include fixture setup and the replacement generates fresh
password hashes. These timings and tiny file sizes do not measure throughput
or compression.

The importer reopened the staged destination after a controlled stop
following the first user. It compared both users, password hashes and
the post's author, timestamp, title and multiline body. A second replay
preserved parity. The next post used ID 3 after ID 2 had been deleted.
The importer refused a retry after that write. The SQLite digest stayed
unchanged.

This is a serial, offline rehearsal. Use a fresh private staging directory.
Keep authentication data local and replication disabled. The adapter joins
in memory and reserves IDs separately from inserts. It cannot coordinate
concurrent writers. A controlled close does not exercise a power failure.
For an unexpected mismatch discard staging and repeat from the original
snapshot. Before permitting new writes test rollback to SQLite. Once new
writes exist, reconcile them before reverting. Mobile limits, production
scale and live cutover remain outside this run.
