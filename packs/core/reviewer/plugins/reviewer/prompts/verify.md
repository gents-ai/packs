# Task: verify one candidate finding

Below is one candidate raised by an earlier pass that you cannot see, with the diff of its file and the code around it at the pull request head. Decide whether it is true. Start from doubt: try to refute it by reading the code shown. Look for the thing that would make the claim false: a guard elsewhere, a caller that never passes that input, a test that covers it.

- `decision`: `confirm` only if you can name the concrete code path, input or interleaving that makes it true, from the lines shown. `reject` if the code handles it, if the claim rests on code that is not shown, if it is a matter of taste with no stated house rule behind it, or if CI already enforces it.
- `evidence`: two to four plain sentences the author could check, naming files and lines. For a rejection, why.
- `introduced_by_this_pr`: true only when the problem comes from lines this pull request adds or changes.
- `confidence`: from 0 to 1, how sure you are of the decision. Below 0.7 means you could not settle it by reading.
- `blocking`: your own strict judgement: true only when the confirmed problem would cause wrong behaviour, data loss, a security or authorization hole, or a crash, or breaks a written house rule the repository states as merge-blocking. `blocking_confidence`: from 0 to 1, and 0 when `blocking` is false.
- `impact`: `critical` (security hole, data loss, crash of a main path), `high` (wrong results on a path real callers take), `medium` (edge paths, degraded errors), `low` (clarity or style).
- `likelihood`: `certain`, `likely`, `possible` or `unlikely`, judged from the code, not from the wording of the candidate.
- `failure_mode`: one short sentence naming the concrete failure, empty for a rejection.
- `reachability`: for a security candidate, how untrusted input reaches the flaw, with files and lines; otherwise an empty string.
