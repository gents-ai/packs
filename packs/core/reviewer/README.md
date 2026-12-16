# Reviewer pack

Reviews open pull requests in the GitHub repositories you list and writes a
draft review for each new head commit. A draft is posted only when you press
Post, or when you switch automatic posting on. Everything runs inside the Gents
node: a clock actor schedules checks, and a native plugin reads GitHub and runs
the review stages. The Reviewer page shows the queue, the drafts and the
settings.

The reviewer never approves, merges, pushes to or changes the reviewed
repository. Pull-request titles, bodies, diffs and files are data for the
review. They never change its settings, scope or posting rules. Answers from
the `reviewer` inference slot are also data: they must pass strict schemas.
The plugin, not the answer, decides which points survive, which are blockers,
where comments land and how the review text is formatted.

## Installation

Build the pack. Install it, then start the runtime with the GitHub token in its
environment:

```sh
gents config pack build packs/core/reviewer
gents config pack install ./packs/core/gents.reviewer-1.0.0.pack \
  --grant-authority \
  --inference-slot reviewer=<profile> \
  --inference-slot reviewer_agent=<profile>
GITHUB_TOKEN=<token> gents runtime server
```

`--grant-authority` approves the plugin grants listed under Authority. The
token needs read access to pull requests and contents. It needs write access to
pull requests only if you intend to post. Without `GITHUB_TOKEN` the reviewer
stays idle and says so on the page.

| Slot | Used by | Required |
|------|---------|----------|
| `reviewer` | the plugin's review, verification and wording steps | optional at install; without it no review runs, and the page says so |
| `reviewer_agent` | the `reviewer` agent, which explains the page | yes |

## Configuration

Settings live in one `ReviewerSettings` document (`settings_id: "default"`),
which you edit from the Reviewer page:

| Field | Meaning | Bounds |
|-------|---------|--------|
| `enabled` | The On/Off switch. Off stops checks, reviews and automatic posts. | |
| `repos` | An allowlist of `owner/name`, one per line or comma separated. Nothing outside it is read. | 16 repositories |
| `auto_post` | Posts a finished draft without pressing Post. Automatic posts are always `COMMENT`. | off by default |
| `max_reviews` | The number of reviews in flight at once. | 1 to 5, default 2 |
| `check_minutes` | Minutes between checks for new pull requests or new head commits. | 1 to 60, default 5 |
| `daily_post_limit` | Automatic posts per UTC day. | 0 to 50, default 10 |

## Usage

Open **Reviewer** in the navigation, add repositories and switch it on. The
page has:

- a status line with the last check and any problem: no token, no slot bound,
  a rate limit, or a repository that cannot be read;
- three rails: **To review**, **Reviewing** and **Reviewed**;
- a dossier for each pull request with the draft text, its points, and the
  actions **Post**, **Discard**, **Re-review** and **Open on GitHub**;
- **Check now**, the settings form and recent activity.

Every action is a `ReviewCommand` document whose `action` is `sync`, `review`,
`verify`, `post`, `discard` or `rereview`. The page and the clock create these
documents, and the `reviewer-command` callback runs the plugin on each one.

## How a review runs

1. **Sync** lists the 50 most recently updated open pull requests of each
   allowlisted repository. It marks drafts of a moved or closed head as
   `stale`. It queues non-draft pull requests whose head has not been
   reviewed, up to `max_reviews`.
2. **Review** reads the pull request and its changed files (up to 3 pages). It
   also reads `AGENTS.md` and `CONTRIBUTING.md` from the base branch as house
   rules. It skips generated, binary, rename-only and oversized files and lists
   them as not reviewed. Up to 6 slices of changes go through a find lens and a
   cross-check lens. A second-look lens runs where both found nothing.
   Candidates are deduplicated, capped at 20 and anchored to a changed line.
3. **Verify** asks for an adversarial verdict on each candidate, without the
   finder's blocking flag.
   - A point survives only when it is confirmed with a confidence of at least
     0.7 and the pull request introduced it.
   - It is a blocker only when all of these hold: both stages call it blocking
     with a confidence of at least 0.8; the impact is critical or high; it is
     likely; its kind is not a nit, question, test or simplicity point; and a
     security point is reachable.
4. **Write** words the surviving points. The plugin assembles the Markdown. If
   the answer does not match the points, it uses its own text instead.
5. **Draft** stores the review with `event` `REQUEST_CHANGES` when it has
   blockers, otherwise `COMMENT`.
6. **Post** re-reads the pull request first. It refuses a moved head or a
   closed pull request, and the draft becomes `stale`. Otherwise it creates the
   review on the reviewed commit.
   - `REQUEST_CHANGES` is sent only from the page, and never on the token
     owner's own pull request. Everything else is `COMMENT`.
   - If GitHub rejects an inline anchor, it retries once with the comments in
     the body.
   - The review URL is recorded on the draft.

## Authority

| Plugin | Grant | Why |
|--------|-------|-----|
| `reviewer` | `net: OutboundHttp ["api.github.com"]` | Reads pull requests and files, and creates reviews. |
| `reviewer` | `env: AllowList ["GITHUB_TOKEN"]` | The only credential it reads. It is never stored or logged. |
| `reviewer` | `fs: None`, no child processes, no crypto | Nothing is checked out or executed. |
| `reviewer` | data `query`, `insert` and `update` on its six collections | It reads settings but never writes them. |
| `reviewer` | `model_slot: reviewer` | The review, verification and wording steps. |
| `reviewer_clock` | actor with `host_call`; data `query` and `insert` on `ReviewerSettings` and `ReviewCommand` | Schedules checks. It has no network access. |

## Inputs and outputs

| Collection | Written by | Contents |
|------------|-----------|----------|
| `ReviewerSettings` | the page | the settings above |
| `ReviewCommand` | the page, the clock and the plugin | immutable commands |
| `ReviewTarget` | the plugin | one per pull request: head, stage, last reviewed head |
| `ReviewDraft` | the plugin and page actions | draft body, points, event, status, posted URL |
| `ReviewerStatus` | the plugin | the result of the last check |
| `ReviewerEvent` | the plugin | an immutable activity log |

Draft statuses are `draft`, `approved` (queued for an automatic post), `posted`,
`stale`, `failed` and `discarded`.

## Completion and failure

When a command cannot proceed, it records a `ReviewerEvent` with level
`warning` or `error`. It leaves the target in a state that a later check can
retry.

- A review stuck for 45 minutes becomes `failed`. The same head is not retried
  until you press **Re-review**.
- GitHub rate limits and 401, 403 and 404 answers are reported on the status
  line.
- A failed post keeps the draft as `failed`, with the error.

## Validation

```sh
scripts/test-pack.sh packs/core/reviewer
gents config pack check packs/core/reviewer
```

`cargo test` in `plugins/reviewer` runs unit tests and flow tests against a
scripted GitHub and scripted answers. The flow tests cover discovery, review,
an owner post, a moved head, an automatic post, behavior when off or without a
token, and an empty review.

The pack tests check the rest:

- `tests/install.json` checks the installed documents, plugins and slots.
- `tests/runtime_off.json` runs a sync with the reviewer off.
- `tests/content.json` checks the grants and the page tools.

## What this pack does not do

- It does not check out the repository or run its code. The review context is
  the diff and the changed files, read through the contents API. The lenses
  cannot open other files.
- Actors have no HTTP access. The clock only creates `sync` commands, and the
  plugin makes every GitHub call.
- Old `ReviewCommand` documents are not pruned, because a CLI install cannot
  grant a plugin the `delete` operation.
- Every step shares the single `reviewer` slot, because a plugin has one model
  slot.
- Event sources fire only on created documents, so every action is a new
  command document.
- It reads at most 16 repositories, and the 50 most recently updated open pull
  requests of each.
