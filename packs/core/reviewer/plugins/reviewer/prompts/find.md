# Task: find candidate findings

Read the diff and the files above properly: the changed functions whole, not only the hunks, and what they call and what calls them when it is shown. Check each changed path against its failure, empty and boundary cases, its trust boundaries, its ordering and concurrency, the data it writes, and the house rules that apply. Where the change adds or edits text that promises a behaviour (an error, a refusal, a bound), check the code against each promise.

Produce candidates only; a separate step tries to refute each one. Fewer is better; at most eight.

- `claim`: one precise, checkable sentence naming the input, code path or interleaving, and what goes wrong.
- `path`, `line`, `start_line`, `side`, `anchor_text`: where the comment belongs, as described in rule 8. `start_line` is null unless the point spans several consecutive changed lines of one hunk.
- `evidence_read`: the files and line ranges shown above that make the claim true, as `path`, `start_line`, `end_line`.
- `blocking`: true only for a blocker: a defect this pull request introduces that would cause wrong behaviour, data loss, a security or authorization hole, or a crash, or a violation of a written house rule the repository states as merge-blocking. Style, naming, simplicity, missing tests, questions, nits and anything you are not sure of are never blockers.
- `impression`: one sentence naming something specific that is sound in this part of the change, or an empty string.
- `checked`: short noun phrases naming what you examined in substance.
- `not_checked`: code that mattered and that you were not shown.
- `preexisting_notes`: problems this pull request did not introduce, one sentence each, at most three.
