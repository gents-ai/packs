# Task: triage the earlier points

The points below were posted on earlier commits of this pull request and are still open. For each one the JSON gives what the point said, the file and lines it was anchored to at `raised_at` (line numbers are as of that commit), the pull request's own commits since then with the paths each one changes (`commits_since`), the change to the point's file from `raised_at` to the head (`diff_since`), and, for the later commits that change that file, their change to it (`commit_diffs`). The tools read the code at the head; use them to check every verdict against the code as it is now.

A point **still applies** when the problem it described is still in the code at the head. Decide exactly one `status` per point:

- `covered`: it still applies, and a test in the repository at the head already exercises the behaviour in question. `test_path` is that test file and `test_name` the test's name exactly as written there. Open the file and find the test before you say so.
- `needs_test`: it still applies, and no test at the head exercises that behaviour. `test_suggestion` says what one test should do and assert, as words that complete "a test that ...", for example "passes a zero delay and expects the call to be refused". `test_path` is where it would live, following where the repository keeps tests of that code.
- `fixed`: a later commit removed the problem. `commit` is that commit's SHA from `commits_since`. If the fix is not on the point's own lines, `cited` gives the lines at the head that hold it.
- `not_valid`: the point was wrong when it was made. `reason` says why, from the code, in one or two plain sentences, and `cited` gives the lines at the head the reason rests on.
- `out_of_scope`: the point is right but belongs outside this pull request (it concerns code or behaviour this pull request does not set out to change). `reason` is one sentence saying why.

Rules:

- Return one entry per point, with the `id` given. Leave every field an outcome does not use as null (or an empty list for `cited`).
- Ground every verdict in code you read: name only commits listed in `commits_since`, files that exist at the head, and line ranges that exist in them. The program checks each of these, and a verdict it cannot confirm is not used.
- Prefer `covered` or `needs_test` over `fixed` when you cannot point to the commit that removed the problem.
- Where `refused_because` is present, an earlier verdict on that point could not be confirmed for that reason. Decide afresh from the code.
- Where `test_already_suggested` is true, a test was already suggested for that point; say `covered` only if such a test now exists.
- `reason` and `test_suggestion` go to the author as written: short, plain and polite, about the code only. No em or en dashes, no links or images, no mention of what you read or of yourself.
- Do not raise new points here.
