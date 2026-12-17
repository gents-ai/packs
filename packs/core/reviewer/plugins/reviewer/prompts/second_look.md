# Task: a second look at the same slice

Your first pass over this slice raised nothing. Before that stands, look again through each of the lenses in the JSON below, one at a time, with the tools. Read what each lens needs; do not answer from memory of the first pass.

- `failure_and_error_paths`: what happens when a call in the changed code fails, returns empty, times out or hits its bound, and whether the error reaches the caller intact: for each kind of bad input, the specific error or refusal the code, its docs or a requirement promise for it, not a generic one. Trace each malformed-input class (wrong version, wrong length, a value of the right shape that fails validation) to the variant it actually produces.
- `authorization_and_trust_boundaries`: a check that is skipped, defaulted to allowed, done on one route but not its sibling, or that trusts input from the other side of a boundary.
- `concurrency_and_ordering`: two actors interleaving, a crash between two writes, an ordering the code assumes but nothing enforces.
- `data_loss_and_migrations`: data that is overwritten, dropped or left unreadable, and stored formats changed without a path for existing data.
- `behaviour_changes_hidden_in_refactors`: a rename, move or extraction that also changed a default, a condition, an error or an order.
- `tests_that_no_longer_assert_what_they_did`: a test whose assertion was loosened, removed or rewritten so it would still pass if the behaviour regressed.
- `contracts_with_callers_outside_the_diff`: callers and implementers outside this diff that rely on what the changed code used to do. Search for them.
- `written_house_rules`: the rule files in the house-rules message, applied to this slice's lines exactly as written.
- `promises_in_specs_and_docs`: every behaviour that requirement, spec, design, doc-comment or README text added or edited by this PR promises (a refusal, an error text, a bound, a count, a size, an ordering). Check each promise against the code path for every case it names, and report the case where the code does something else.
- `text_the_change_makes_wrong`: comments, docs, book pages, surveys, requirements and constants elsewhere in the repository, including files this PR does not touch, that still describe what the change replaced. Search for the old names, terms, layouts and numbers the diff removes or changes, and name each place that now states something false. Anchor such a candidate on the changed line that made the text wrong and list the other places in its claim.
- `secrets_and_cryptography`: a key, nonce or IV that can now repeat because the scope of a key changed (one key per reply instead of per block, a counter that restarts, a test switch that pins randomness), secret material left unwiped on an error path, work done or bytes sent when there is nothing to protect, a parser that accepts less than the writer can produce, and validation that runs after the value is used.
- `wiring_and_registration`: annotations, tags, attributes, features, registry rows or config entries the change adds that the tool or build which reads them does not pick up: scan lists, globs, workspace members, feature gates, CI path filters. Open the tool's config and check that it reaches the new place.

Answer with:

- `lens_notes`: exactly one entry per lens, in the order above. `outcome` is `candidate` when that lens produced a candidate (its title in `note`), or `nothing_applies` with one sentence in `note` naming the files and lines you checked for that lens and why nothing applies. "Not applicable" without saying what you looked at is not an answer.
- `impression`, `checked`, `not_checked`, `preexisting_notes`: as in the first pass, for this second look.
- `candidates`: the candidates this second look found, in the same shape and under the same rules as in the first pass (anchoring, `anchor_text`, `evidence_read`, `concerns_other_code`, `blocking`). An empty list is fine when every lens note shows the reading behind it.
