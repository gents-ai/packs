# Reviewer pack

Reviews your local changes from their git history before they are pushed,
and, if you turn it on, open pull requests in the GitHub repositories you
allowlist. Each change is read in stages, every
point is verified against the code, and the result is a draft. A draft is posted
only when you press Post, or when automatic posting is on and every guardrail
allows it. A local review stores a private record. After pushing, the owner can
share a receipt that others can check against the submitted revision.

Gents runs the review stages:

- a clock actor schedules checks;
- a main plugin discovers work, plans a review, assembles the draft and posts;
- one plugin per reading stage asks its own inference slot.

The **Reviewer** page shows the lanes, a dossier for each change, activity,
usage by stage, and every setting.

The reviewer never approves, merges, pushes to or changes a repository.
Pull-request text, diffs, files and working trees are data for the review. They
never change its settings, scope or posting rules. Answers from the inference
slots are data too: they must pass strict schemas. The program decides which
points survive, which are blockers, where comments land, how the text is
formatted and what is posted.

## Installation

**Bind the stage slots, not just `reviewer_agent`.** The agent answers questions
about the page. It does not read the change or serve as a fallback model.
On Gents v1.0.0-rc8 the host accepts only OpenAI-compatible **Chat Completions**
profiles for plugin slots. ChatGPT (Responses) and Claude subscription profiles
can run the agent but not the stages. Preview the install with the intended
bindings first. If the host rejects a stage profile, omitting the binding
will not enable reviews.

```sh
gents config pack build packs/core/reviewer
gents config pack install ./packs/core/gents.reviewer-1.2.1.pack \
  --grant-authority \
  --inference-slot find=<strong profile> \
  --inference-slot verify=<careful profile> \
  --inference-slot cross_check=<profile> --inference-slot second_look=<profile> \
  --inference-slot audit=<profile> --inference-slot escalate=<profile> \
  --inference-slot write=<profile> --inference-slot triage=<profile> \
  --inference-slot suggest=<profile> \
  --inference-slot reviewer_agent=<profile>
gents config pack plugin dirs add <folder holding your working trees>   # for local reviews
gents runtime server   # local reviews only
```

Bind every slot to a profile with `reasoning_effort` set: `medium` for find,
cross_check, second_look, audit, verify and escalate, `low` for triage, write
and suggest. A reasoning model left at its default can spend the whole output
budget thinking on a large slice and return no text. The stage then fails at
once with a message naming the slot, instead of sending the same prompt again.

`--grant-authority` approves the grants listed under Authority. Local reviews
need no GitHub login.

### Connect GitHub on desktop

For remote reviews, stop the local server and run the following from a trusted
packs checkout with Node.js 22+ and GitHub CLI installed. Sign in once with
`gh auth login --hostname github.com` if needed.

```sh
node packs/core/reviewer/scripts/github-desktop.mjs --account YOUR_LOGIN --read OWNER/REPO
```

This starts the server and a helper on `127.0.0.1:18768`. Add the same repository
to the Reviewer page. Repeat `--read` for more repositories. Add `--post OWNER/REPO`
only to allow posting reviews for a repository already granted read access.
Check the page's automatic posting settings first. Posts use your personal
account. Add `--members OWNER` only for organization or team membership policies.

Open **Reviewer → Settings → GitHub access** and choose **Check access**.
Status and Activity show the verified account and the launcher's read and
posting grants for saved repositories. This checks the local grants without
posting anything or testing write access on GitHub. Use the discovery and
automatic posting switches here, then save. Neither switch can expand the
desktop grants.

The helper uses the named GitHub CLI account. It ignores environment tokens,
checks the account and never sends GitHub credentials to the plugins. The
runtime receives temporary session keys. Only run this on a trusted personal
node. Other plugins granted those same environment variables and loopback
access could exercise the same permissions. Stop the helper to disconnect,
then restart with new grants to change access. Reinstall the updated pack
and review its changed authority if upgrading from direct token access.

Each stage can use a different profile and effort. Plugin slots are optional
at install time, but an unbound `find` stops a review with slices to read,
and an unbound `verify` stops one with candidates to check. Bind `escalate`
for a second verdict and `write` for wording. Other unbound stages are skipped
and listed in the draft. The profile suggestions below are subject to the
host's plugin restrictions.

| Slot | Stage | Suggested profile |
|------|-------|-------------------|
| `triage` | earlier points after a push: fixed, covered, needs a test, not valid | any |
| `find` | first reading of each slice, with reads of the code | strong reasoning |
| `cross_check` | a second, independent reading of each slice | an independent profile |
| `second_look` | lens by lens, where both readings found nothing | any |
| `audit` | an empty reading of a risky slice, checked again | careful |
| `verify` | adversarial verification of every candidate | careful, independent |
| `escalate` | a second verification of confirmed points | careful |
| `write` | wording of the verified points | any |
| `suggest` | suggested changes, when `suggest_changes` is on | any |
| `reviewer_agent` | the `reviewer` agent, which explains the page | any |

## Local reviews

Checks run periodically. They do not install a Git hook or prevent pushes.

Add the working-tree folders of a repository to its `local_paths` setting, and
allow that folder for plugins with `gents config pack plugin dirs add`. While
the reviewer is on, each check hashes every configured working tree and reviews
it when it has changed since its last review. **Review again** on the page
forces a review.

1. **Pickup.** On each check, the `local` command binds the folder read-only
   for that one command. The plugin computes the working tree's hash from
   every file's git blob hash, skipping `.git`, links and the root
   `.gitignore`'s patterns. It reviews the tree only when the hash changed since
   its last review. It never runs git or anything from the tree.
2. **The change from local git.** The plugin reads the repository's own
   objects (loose and packed) from the folder's `.git`. The base is the merge
   base of `HEAD` with `origin/<local_base>`, or with the local branch, or with
   the remote's default branch. The change is every file whose blob differs
   from the base tree. With `local_include_uncommitted` (on by default) this
   includes uncommitted edits, and the record says so. Base texts, patches and
   house rules all come from local git objects. A local review, from pickup to
   verified record, makes no GitHub request and needs no token.
3. **Reading.** The same stages, lenses, verification and anchoring as a
   pull-request review run on the local diff. Reads, searches and call sites
   come from the working tree, and house rules come from the base commit's
   tree, never from the change under review.
4. **Record.** A `LocalReview` document keeps:
   - the base commit and where it came from;
   - the commit and branch when known;
   - the tree hash (sha256 over every file's path and blob);
   - the diff hash and each changed file's blob and base blob;
   - the pack and prompt versions, and what each stage ran;
   - every finding with its verdict and its excerpts (path, lines, text and
     sha256).

   Its record hash is the sha256 of that content. Before the record is written,
   every excerpt is read again and every file's blob is compared. The record is
   verified only when nothing changed during the review.
5. **Check.** **Check tree** re-reads every excerpt from the working tree.
   **Check PR** re-reads every excerpt at a pull request's head. Either one also
   re-checks the record hash. The record is verified only when every excerpt
   matches.
6. **Post.** After pushing, enter the PR number. Only the owner can post a
   verified local review. The pack reads the base and head before and after
   listing the files. It stops if either revision moves or a page is missing.
   - **Post** places comments inline only when the changed paths, statuses and
     Git blobs match. The same commit can have different uncommitted edits.
     If the file sets differ, the pack posts commentary with a warning.
   - **Post with receipt** requires a matching change and merge base. It puts
     the findings in one review body so they can be checked together. It
     refuses mismatches instead of falling back to commentary.
   - Neither action approves the PR.
7. **Share.** Copy the review link from the local review page. The recipient
   needs access to the repository. Sharing the link grants no new access.

## Review priority

The draft shows a five-step meter, counts by severity and the number of
distinct files with findings. Removing a point updates the preview. Save
edits before posting. Removing the last blocker clears the change request.
The original local record stays intact.

| Priority | Retained review comments |
| --- | --- |
| 1/5 | None |
| 2/5 | Nits only |
| 3/5 | At least one issue, no blockers |
| 4/5 | One blocker |
| 5/5 | Multiple blockers |

Partial, incremental and commit-only reviews are unscored. The score
excludes free-form notes and does not predict whether a merge will succeed.
A mismatched pull request receives only the earlier commentary.

The GitHub review link opens the same breakdown. With **Post with receipt**,
the digest covers the displayed breakdown and all submitted findings.
Private coverage details stay local. The score carries no authority to approve
or post a review.

## Verify a posted receipt

Run the verifier from a trusted checkout of the packs repository, with your
working directory set to the project under review. You need Node, Git with
`--no-lazy-fetch`, authenticated GitHub CLI access, and local history for
both the PR head and the current base branch. The verifier never checks out
the change, downloads Git objects or runs code from the project.

```sh
node /path/to/packs/packs/core/reviewer/scripts/verify-review.mjs \
  'https://github.com/OWNER/REPO/pull/123#pullrequestreview-456' \
  EXPECTED_GITHUB_LOGIN FULL_HEAD_SHA
```

Choose the author and commit you expect independently. If you have the local
record, pass its full SHA-256 as a fourth argument. **Check tree** and **Check
PR** recompute the local record hash before checking excerpts. A digest copied
from the same GitHub post adds no independent evidence.

The verifier checks the GitHub author and submission time, rejects edits or
a moved head, and recomputes the review body hash and changed-file digest.
It reads the unique merge base and file objects from Git history. Each entry
contains status, path, old blob ID and new blob ID in that order, each followed
by a zero byte. Missing IDs are empty. Paths sort by UTF-8 bytes. The digest
is SHA-256 over the concatenated entries. The receipt supports up to 300
regular-file additions, changes and deletions. Renames, submodules, symlinks
and mode-only changes are outside this format.

The posted review includes the text you choose to share. Its receipt adds only
revision IDs and hashes. The pack does not attach the local record, workspace
path or stored excerpts. Check the draft itself for sensitive details before
posting. Anyone with repository access can read the submitted text.

GitHub supplies the identity and time. A receipt cannot establish that a
particular process ran, that the reviewer found every issue, or that the
private record is authentic. This format carries no DefraDB signature.

## Pull-request reviews (optional)

`discover_pull_requests` is off by default. When it is on:

1. **Sync** reads each allowlisted repository's open pull requests through
   GraphQL. It applies scope, author policy and skip rules, and marks drafts of
   a moved or closed head as stale. It queues each head that is due, within
   `max_reviews` and the daily limits.
   - Author policy: trusted organization or teams, per-repository exceptions,
     and skipped bots and logins.
   - Skip rules: drafts, batch pull requests, the merge queue, approved pull
     requests, labels and title phrases.
2. **Plan.**
   - Read the pull request, its changed files and the house-rule files at the
     base branch.
   - Skip generated, binary, rename-only and machine-data files, and list them.
   - Group the rest into slices by directory, with risk markers: authorization,
     failure paths, concurrency, proofs and models.
   - For each slice, look up the callers of changed functions and the other
     users of the same keys. A re-review after a push reads only what changed
     in the pull request's own diff since the posted review.
3. **Read.** Each slice is read by `find` and `cross_check` through four
   read-only tools: `read_file`, `search`, `list_dir` and `diff_for`.
   - The tools read the head commit through GitHub's read API. Paths are
     confined to the repository.
   - Readers are sent back when they skip changed files. Budgets bound their
     turns, reads and time.
   - `second_look` reads a slice where both found nothing. `audit` checks empty
     readings of risky slices (`min_risk`, up to `max_audits`).
   - Twelve lenses guide the readings, from failure paths to wiring.
4. **Gather.** Each citation must refer to complete lines returned by
   `read_file` during that reading. Search hits, omitted output and lines beyond
   the end of the file do not count. Candidates outside the slice or with
   unsupported citations are dropped. The rest are anchored to a changed line, deduplicated by
   fingerprint and by nearby lines, and capped at `max_candidates`. Points you
   removed before are suppressed.
5. **Verify** grades each candidate adversarially, without the finder's
   blocking flag. `escalate` verifies confirmed points again.
   - A point survives when it is confirmed with at least `min_confidence` and
     the change introduced it.
   - It is a blocker only when all of these hold: both verdicts agree with at
     least `min_blocking_confidence`; the impact is critical or high; it is
     certain or likely; its kind can block; and a security point is reachable.
   - Confirmations need evidence and a concrete failure mode. With
     `confirm_findings` enabled (the default), a missing second verdict keeps
     the finding non-blocking. For security blockers both passes must explain
     reachability. Disabling confirmation permits a single verdict.
   - An unlikely point goes to **Also noticed** in the body, not on a line.
6. **Triage** (re-reviews) decides what became of each earlier point. A point
   is fixed only by a listed commit, and not valid only with cited lines.
7. **Write** and **suggest** word the verified points. The program assembles
   the Markdown using evidence from verification. It does not execute the
   reviewed code or run its tests. It lists what was not reviewed and why, and keeps an export of
   the findings (`{repo, number, head, findings: [{path, line, title,
   severity}]}`).
8. **Post** re-reads the head first. A moved head or a closed pull request
   makes the draft stale. `REQUEST_CHANGES` is sent only for blockers, only on
   someone else's pull request, and from an automatic post only with
   `autopost_request_changes`. Everything else is `COMMENT`. If GitHub rejects
   an inline line, the comments go in the body.

Automatic posting holds a draft for you when any of these apply:

- the repository's `autopost` mode does not allow it;
- the review read a named commit;
- the author is a bot;
- it would request changes without permission;
- it has too many inline comments;
- it is a clean review while `post_clean_reviews` is off;
- with `auto_post_quality_holds`: an incomplete reading, a finding below
  `auto_min_confidence`, or any limitation;
- the daily post limit is reached.

A review of a named commit runs from **Review a pull request** with a head and
base SHA. Merged and closed pull requests can be reviewed this way.

## Configuration

Settings live in one `ReviewerSettings` document (`settings_id: "default"`).
It holds `enabled` and a `config` JSON object, which you edit from the page.
Both the page and the plugin validate against one spec: `plugins/reviewer/spec.json`,
which the page holds as `SPEC`, and a test keeps the two identical. Unknown keys,
wrong types and out-of-range values are refused. Invalid settings keep the
reviewer idle.

| Group | Settings (defaults) |
|-------|---------------------|
| Local changes | `local_include_uncommitted` on, `local_max_files` 20000, `local_max_changed_files` 120 |
| Schedule | `check_minutes` 5, `max_reviews` 2, `daily_review_limit` 40, `discover_pull_requests` off |
| Posting | `auto_post` off, `autopost_request_changes` off, `auto_post_quality_holds` on, `auto_max_inline_comments` 5, `auto_min_confidence` 0.85, `daily_post_limit` 10, `post_clean_reviews` off, `request_changes_when` blockers, `suggest_changes` off |
| Authors | `trusted_author_org`, `trusted_author_teams`, `skip_authors`, `skip_bot_authors` on |
| Skipping | `skip_drafts`, `skip_batch_prs`, `skip_approved` (any, owner, off), `skip_merge_queue`, `skip_labels`, `skip_title_phrases`, `generated_globs` |
| Findings | `max_candidates` 20, `min_confidence` 0.7, `min_blocking_confidence` 0.9, `max_inline_comments` 7, `max_also_noticed` 5, `confirm_findings` on, `max_escalations` 14 |
| Reading | turns and tool calls per stage, `max_tool_calls_per_review` 3000, `max_coverage_nudges` 2, `min_risk` 12, `max_audits` 10, slicing limits, `max_changed_lines` 60000, `tool_max_bytes` 40000, `max_rule_file_bytes` 60000 |
| Re-reviews | `rereview_min_gap_minutes` 180, `rereview_max_per_day` 4, `rereview_max_per_pr` 5, `rereview_min_changed_lines` 1 |

Each repository (up to 16) has these settings:

- `local_paths` and `local_base`, listed first;
- `scope`: requested and mine, mine, requested, or all;
- `include_drafts` and `rereview_on_push`;
- `autopost`: off, own, or all;
- `notes`;
- `rule_files`, read from the base branch;
- `trusted_author_teams` and `review_author_exceptions`.

## The page

- **Lanes**: Local, To review, Reviewing, Reviewed and Needs you.
- **Dossier** for each change:
  - stage and slice progress, coverage, and findings with severity;
  - also-noticed points, and the body and comments, which you can edit before
    posting;
  - the actions Post, Discard, Re-review, Hold, Release, Skip until push,
    Unskip, Cancel and Retry.
  - For local changes it also shows the record and its verification, the pull
    request match, **Check tree**, **Check PR**, **Post** and the hashed
    summary.
- **Start/Stop** switch and **Check now**.
- **Activity**: the log, stats (reviews, findings, posted, rejected) and usage
  by stage (passes, skips, failures, turns, inference calls, reads, bytes and
  time).
- **Settings**: every setting, validated as you type.

## Authority

| Plugin | Grant | Why |
|--------|-------|-----|
| `reviewer` | `http://127.0.0.1:18768`, `REVIEWER_MAIN` | Discover and read pull requests. Post only with the matching repository grant. |
| reading stages | `http://127.0.0.1:18768`, `REVIEWER_READ` | Read through the desktop helper. Cannot post. |
| all review plugins | `bind_dir` on the command's `path` field, read-only | A local working tree, only inside folders the operator allowed. |
| all review plugins | `fs: None` otherwise, no child processes, no crypto | Nothing is checked out or executed. |
| `reviewer` | data `query`, `insert` and `update` on its nine collections | It reads the settings but never writes them. |
| `reviewer_<stage>` | `model_slot: <stage>`; data on settings, runs, passes, targets, commands and events | A stage writes only its own pass and the next commands. |
| `reviewer_clock` | actor with `host_call`; data `query` and `insert` on `ReviewerSettings` and `ReviewCommand` | Schedules checks. No network. |

## Inputs and outputs

| Collection | Contents |
|------------|----------|
| `ReviewerSettings` | `enabled` and the `config` JSON |
| `ReviewCommand` | immutable commands; `path` names a working tree for local commands |
| `ReviewTarget` | one per pull request or working tree: stage, holds, skips, dismissed points |
| `ReviewRun` | a run's plan: slices, context, limitations, local state |
| `ReviewPass` | one stage unit's answer and usage |
| `ReviewDraft` | body, comments, points, coverage, stats, export, status |
| `LocalReview` | the verifiable record of a local review |
| `ReviewerStatus`, `ReviewerEvent` | the last check, and the activity log |

## Completion and failure

- If a required stage has no binding, or no stage returns a valid answer,
  the run fails without a draft, local record or post. After fixing the
  bindings, use **Review again** for an unchanged local tree or **Re-review**
  for a pull request.
- A unit that fails, or answers outside its schema after two corrections, is
  recorded as failed. Partial drafts name the limitation.
- A unit idle for 25 minutes is retried at most twice. A run idle after its
  retries, or older than 4 hours, fails. The same head is not retried until you
  press **Re-review** or **Retry**.
- GitHub errors and rate limits are reported on the status line. A failed post
  keeps the draft as `failed`, with the error.

## Validation

```sh
scripts/test-pack.sh packs/core/reviewer
gents config pack check packs/core/reviewer
(cd packs/core/reviewer/plugins/reviewer && cargo test)
```

- `cargo test` runs unit tests and whole-review flow tests against a scripted
  GitHub and scripted stages. They cover:
  - a seeded bug that is found, and a clean change that yields nothing;
  - rejection and grading;
  - malformed answers and unbound slots;
  - a stale head, never approving, the allowlist and stage-plugin refusals;
  - every automatic-posting guardrail;
  - local pickup, hashing, excerpt re-checks that pass and fail, and posting
    by content match or as commentary.
- `tests/*_test.mjs` test the page's lanes, actions, commands and settings
  validation.
- `tests/install.json`, `tests/runtime_off.json` and `tests/content.json` check
  the install, a sync while off, the grants and the page tools.

## Limits

- Callback plugins cannot run jobs or tools, so stages are not agents with
  shells. Reading uses the program's four read-only tools over GitHub, or over
  the bound working tree.
- GitHub code search covers the default branch only and allows few requests a
  minute. Matches are re-read at the head commit, and results say what was
  searched.
- A plugin cannot see which profile a slot is bound to, or the token usage of
  an answer. The record names the slot of each stage, and usage is counted in
  inference calls and bytes.
- A linked worktree keeps its git metadata outside its folder, so configure
  the main checkout. Untracked files that the root `.gitignore` does not cover
  count as part of a change that includes uncommitted edits.
- Records are hashed, not signed: plugins have no signing key.
- Packs cannot see Gents-managed workspace or repository-placement documents,
  and no commit, seal or integrate event reaches a pack. Local working trees
  are therefore configured by path and picked up by polling on each check.
- Old command documents are not pruned, because a CLI install cannot grant
  `delete` on released Gents builds. The clock cannot call GitHub itself
  either, because actors have no HTTP host call there. Both are planned in
  Gents and would let this pack prune commands and check without a plugin
  round.
