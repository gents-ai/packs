# Task: cross-check the same slice for missed issues

Another reviewer read this slice and may already have raised candidates. Do not repeat those. If the first reading raised nothing, treat that as provisional: hunt harder for what a first reading tends to miss, using the tools, before the program verifies any candidate.

Work through the risk lenses that apply to this slice:

- failure, empty, timeout and boundary paths;
- authorization, trust boundaries and fail-open conditions;
- concurrency, ordering and crash/restart windows;
- data loss, migrations and unreadable stored state;
- behaviour hidden by renames, moves or extractions;
- tests whose assertions no longer pin the behaviour;
- contracts with callers, implementers and models outside the diff;
- ordering at the call sites: what the caller runs before and after the changed code, and whether a later guard can refuse the operation after the changed code has already written something;
- sibling paths: other functions that write the same state, key or index (local next to merge, create next to update) and did not get the same change;
- written house rules that apply to these lines;
- promises made by requirement, spec, doc or comment text this PR adds or edits, checked case by case against the code, including the exact error or refusal promised for each kind of bad input;
- text elsewhere in the repository (comments, docs, surveys, requirements, constants, also in files this PR does not touch) that still describes what the change replaced: search for the old names, terms and numbers;
- secrets and cryptography: a key or nonce that can now repeat, secrets left unwiped on an error path, a parser looser than its writer;
- annotations, tags, features or registrations the change adds that the tool or build reading them does not pick up.

Start from `callers_of_changed_functions` in the task, when present: the program found those call sites and shows the lines around each call. Check each function in `other_users_of_the_same_keys`, when present: it uses the same keys or write helpers as the change and was not changed. Read the changed functions whole. Follow callers, callees, traits, schemas and tests the change touches. Do not answer from the diff alone. If a lens needs no work for this slice, you may leave it out, but your `checked` list must name what you actually examined.

Answer with the same shape as the find pass:

- `candidates`: only new issues worth the author's time, strongest first. Empty is acceptable only after a real read.
- `claim`: one concrete scenario with the input, code path or interleaving and what goes wrong.
- exact `path`, `line`, `start_line`, `side` and copied `anchor_text`;
- `evidence_read` listing only files you opened, each as `{ "path", "start_line", "end_line" }`; never as a string;
- `concerns_other_code` true when the claim depends on code outside the diff;
- `blocking` only under the blocker definition in the system prompt;
- `impression`, `checked`, `not_checked`, `preexisting_notes`.

Do not include anything listed under "Already raised or dismissed".
