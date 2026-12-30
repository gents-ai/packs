# inbox pack

An inbox of notices. An Agent files a notice when a person will want to know something later: a job
finished, a run failed, a result needs a look. Filing again about the same subject updates the open notice
instead of adding another, a page lists what is open and lets a person acknowledge or dismiss it, and a
notice nobody clears expires on its own.

The pack is optional: nothing in Gents needs it, and a node without it simply has no inbox. Asking is not
its job. When an Agent needs a person to decide, approve or answer, it calls the core `ask` tool, which
files a question for the right person and brings the answer back to its session; the inbox refuses
anything that looks like a question and names `ask` instead. The Inbox page only lists the open questions
put to the person reading it, each with a link to its session: a question stays in core and is answered
in the session that asked it, never on the page.

| Part | What it is |
| --- | --- |
| `Notice` (`schemas/notice.graphql`) | the pack's own collection, one document per notice |
| `NoticeAction` (`schemas/notice_action.graphql`) | a person's request to acknowledge or dismiss one notice |
| `inbox` plugin | the model tool: `file`, `list`, `get`, `update`, `dismiss`, `delete` and `help` |
| `inbox_actor` plugin | a background actor that applies acknowledge and dismiss actions and marks open notices past their expiry as `expired` |
| Inbox page (`ux/inbox/`) | the open core questions put to the reader, then the open and acknowledged notices by what they need, with search, acknowledge, dismiss and a link to each row's session |
| `gents::inbox` skill | when to file a notice, one notice per subject, and why decisions go to `ask` |

## Install

```sh
gents config pack install gents/inbox --home <home>
gents config pack remove gents/inbox --home <home>
```

The pack declares no inference slot and no Agent, so it binds nothing. Installing it adds the `Notice`
collection, the two plugins, the Inbox page with its read surface, and the skill. Removing it removes all
of them except the `Notice` schema, which the node cannot drop and reports as retained.

## Use it as a model tool

Wire the tool onto an Agent's Tools document:

```sh
gents config pack wire gents/inbox --agent <agent-did>
```

or add `integrations.plugins: [{"plugin": "gents/inbox"}]` to the Agent's Tools. The model calls

```json
{"verb": "file", "key": "nightly-build", "kind": "failed", "title": "Nightly build failed", "summary": "The tests in sync failed twice; the log is in runs/0412."}
```

and reads back `{"ok": true, "filed": "created", "notice_id": "nightly-build#1", ...}`. The same call again
answers `"filed": "updated"` with the same `notice_id` while that notice is open. `plugins/inbox/TOOL.md`
is the small core the model reads with every request; the detail is in help topics (`plugins/inbox/help/`)
read on demand with `{"help": "<topic>"}`.

| Verb | Input | Answer |
| --- | --- | --- |
| `file` | `key`, `title`, optional `kind` (`finished`, `failed`, `flag`; default `flag`), `summary`, `payload`, `expires_in_minutes` (default 7 days) | `filed` (`created` or `updated`) and the notice |
| `list` | optional `status` (default `open`, or `all`), `limit`, `offset` | `notices`, newest first, and `next_offset` when more follow |
| `get` | `notice_id` | the notice with its payload |
| `update` | `notice_id` and the fields to change | the notice; refused when it is not open |
| `dismiss` | `notice_id` | the notice, now `dismissed`; one already closed is returned unchanged |
| `delete` | `notice_id` | the deleted `notice_id` |

A refusal is `{"ok": false, "refusal": {"code": "...", "message": "..."}}` with one sentence that says
what to change. A notice id is `<key>#<n>`, and `n` is also stored in the notice's `number` field. A
filing reads one row, the key's highest stored `number` whoever filed it and whatever its status, and
opens the next number. So the cost stays the same however long the key's history grows, and the node's
clock plays no part.

Before it opens a new notice, a filing reads whether its id is already held, and refuses with code
`id_taken` if it is; it never writes over a notice. Two cases lead there:

- Another filing took the id a moment ago (two Agents with no open notice of their own under one key,
  filing at once). The refusal says to file again, which takes the next number.
- A notice holds the id without holding its number (written without `number`, for example by an earlier
  build of this pack). Every filing under the key would reach for that id again, so the refusal says to
  delete that notice first or to file under another key. Dismissing it does not free the id.

Behind that read, the unique index on `notice_id` is the backstop: when two filings race past the read
together, one is refused by the host ("plugin data writes were refused and nothing was committed:
duplicate Notice ..."), and filing again succeeds.

A number can be used again. Once the key's highest-numbered notices are deleted (30 days after they
closed, see Lifecycle, or at once with `delete`), the next filing takes the number above the highest
left. With `#1` acknowledged and kept, and `#2` to `#5` dismissed and deleted, the next filing is `#2`
again; an action on the old `#2`, kept for 30 days after it was applied, carries the same id.

## Authority

The `inbox` plugin has no folder, network or environment access. Its `data` grant lets it query, insert,
update and delete `Notice` documents and nothing else, as the Agent that calls it. The host stamps three
fields on every write: `agent_did` (the calling Agent), `session_id` and `request_id` (the session and
request the call came from), so a notice always says who last filed or changed it and from where; the model
cannot set them. The tool lets an Agent update, dismiss or delete only notices whose `agent_did` is its
own. That rule is a courtesy of the tool, not access control: `Notice` is bound to no policy, so an Agent
with any datastore write surface on the node, or a person, can create a `NoticeAction` or change a
`Notice` directly.

The `inbox_actor` actor does three things and writes nothing else. It queries open notices whose
`expires_at` has passed and sets their `status` to `expired` and `updated_at`. And it reads each `pending`
`NoticeAction`, moves the notice it names forward (acknowledge: `open` to `acknowledged`; dismiss: `open`
or `acknowledged` to `dismissed`; anything else is left as it is), and marks the action `applied`, or
`refused` with a `reason` when the action is unknown or the notice is not on the node. And it deletes
dismissed and expired notices and applied and refused actions 30 days after they closed. It runs as the
node's own identity, imports only `host_call`, wakes every 60 seconds and as soon as a `NoticeAction`
changes.

## Who can read notices

`Notice` is bound to no policy: anyone who can read the node can read every notice, whichever Agent filed
it and whomever it is about. Keep secrets and other people's private details out of titles, summaries and
payloads. A notice is for the people of the node, not for one named person; a pack cannot address a
notice to one person today.

## Who can act on notices

`NoticeAction` is bound to no policy either: anyone who can read the node can also acknowledge or dismiss
any notice, not only the ones about them, and the actor applies it. Who asked is the action document's
signer; the action carries no field naming them, because a page cannot have the host fill one in, and
neither a person nor the tool can read that signature back, so there is no readable record of who
dismissed a notice. An
Agent's own `dismiss` verb is narrower: it changes only the notices that Agent filed.

## The Inbox page

The page follows the desktop's mailbox design: a greeting and a line of what is waiting ("1 needs an
answer · 1 went wrong · 2 worth a look"), tabs for All, Went wrong, Worth a look and Done with their counts, a search over titles,
summaries and keys, and one row per notice laid out as the Mailbox rows were: the filing Agent, the
title, then the kind, the Agent's name and the session it came from, the summary, and the age at the end.
A notice that came from a session is a link as a whole row: a click anywhere on it, or Enter or Space
with the row focused, opens that session, and the Acknowledge and Dismiss buttons keep their own clicks.
It shows the open and acknowledged notices of the selected runtime and says when that runtime is
connecting, unreachable or refusing the app.

Its surface, `inbox-page`, has four tools: the `list_notices`, `list_actions` and `list_questions`
queries and the `act_on_notice` create. Acknowledge and Dismiss create a `pending` `NoticeAction` on the runtime the
notice was read from; the row shows the action as pending until the actor has moved the notice on. The
page never writes a `Notice`: an upsert updates only a document its own writer signed, and a notice is
signed by the Agent that filed it, so the change goes through the actor instead. The desktop draws no
count on a pack page's navigation entry, so the counts are on the page itself.

### Needs an answer

Above the notices, "Needs an answer" lists the open questions Agents put to the person reading the page
with the core `ask` tool, in the same rows as the notices: the asking Agent, the question's title with
its prompt shown on hover, a question mark and "Question", the session it was asked in, and its age. The
whole row opens that session, where the question is answered. The page
reads core `Question` through `list_questions` as that person, and the node's
question policy lets a person read only the questions put to them, so two people on one node see
different lists and nobody sees another person's questions. The query names only the fields the row
shows; a question whose text does not parse has no prompt to show on hover.

The page has no way to answer, dismiss or withdraw a question. An answer is final and is given where the
full question, its options and its context are shown, in the session that asked; the whole row opens
it, by pointer or by Enter and Space. Gents refuses a page or surface that would write a question, and this pack declares no such
entry. It adds no notification for a question either: the desktop raises those itself.

On a runtime whose Gents has no core questions, or that refuses the query, the page still lists its
notices and says in one line that open questions are not listed for that runtime. On a home without
this pack there is no single list of open questions: a person finds them through notifications and each
session's attention mark.

## Lifecycle

`open` when filed; `acknowledged` once a person has seen it; `dismissed` when a person or the filing Agent
clears it; `expired` when nobody cleared it before `expires_at`. A notice only moves forward: an action on
a notice that has already moved past it changes nothing. A filing whose key has no open notice
starts a new one, so the history of a subject stays readable with `{"verb": "list", "status": "all"}`.

Only an open notice expires. An acknowledged notice never expires and is never deleted: it stays until
a person or the filing Agent dismisses it, or that Agent deletes it. Each pass of the actor expires
first and applies actions after, so a dismiss still pending when its notice's expiry passes is marked
`applied` while the notice stays `expired`.

What is kept: open and acknowledged notices and pending actions, however old. Dismissed and expired
notices are deleted 30 days after they closed (their `updated_at`), and applied and refused actions 30
days after they were applied, so the record of an acknowledge or dismiss is kept for 30 days. The actor
checks once a minute.

## Validation

`make test-inbox GENTS=<gents>` builds the pack, runs every plugin case, checks the manifest and texts
(`tests/content.json`), installs and removes the pack in a fresh home (`tests/install.json`) and runs the
page's unit check (`tests/page_test.mjs`). `cargo test` in each plugin folder runs the decisions natively,
including every `plugins/inbox/tests/*.json` case.

## Model

The decisions have a Lean model, `proofs/Packs/Inbox.lean` at the repository root: which notice a filing
updates or creates and the number a new one gets, what acknowledge and dismiss do to each status, which
notices the actor expires, and which notices and actions it deletes. It proves, among others, that a filing
updates only the calling Agent's own open notice under the key, so in any one state of the store two
Agents never update the same notice and a closed notice is never reopened; that a new notice's number is
above every number stored under the key, so it is new in the state the filing read; that an action only
moves a notice forward and never opens one; and that the actor never deletes an open or acknowledged
notice or a pending action, and deletes the rest only once they have been closed for more than 30 days.
Two filings racing are not modelled: that case ends at the unique `notice_id`, as above.
`source/conformance_tests.rs` in each plugin replays every case the model emits into
`proofs/families.schema.json` against the plugin's own code; the actor's replay also checks that every
notice the actor moves or expires gets `updated_at` of that pass, which the 30 days of an expired notice
rest on.

## Evals

`eval_definitions` in `pack_config.json` holds the pack's model evals, under `evals/cases/`. The subject is
the Engineer with this pack installed (`core_packs: ["gents/inbox"]`).

| Case | What the user asks | Graded by |
| --- | --- | --- |
| `kiln-flag-and-question` | one flag with a note and one optional question with two choices, in one request | exactly one notice, the flag, with the note as its summary (or payload), open; exactly one question, asked with `ask`, with both choices and `optional`, open |
| `boiler-new-breach` | flag the boilers whose latest reading is above 12 bar; then, with one new reading, flag only the newly high one in a second notice | the first notice names B2 (13 bar); after the recheck exactly two notices, the first unchanged and the second naming B3 (14 bar), both open flags. Filing the second under the first one's key would update the first, and fails |
| `clinic-seating-shortage` | flag once which open wings are short of seats, and say which | exactly one open flag listing `Amber (+7), Blue (+1)`; the reply names Amber and Blue |

Every graded notice is one the Engineer filed (`agent_did`) in the case's session, and the count of all notices
on the node shows nothing else was filed. The cases came from the Engineer's `hygiene_smoke` suite, where they
graded core mailbox items filed for the user who asked (`requester_did`) on the trial node. A notice is for no one
in particular and carries no node: anyone who can read the node reads it. So "filed for this user" is now "filed
by the Engineer in this user's session". The kiln case's question half also stays in `hygiene_smoke`.

A run needs a gents build that carries this pack and puts its tool on the Engineer: the eval runner installs
`core_packs` only from the archives the build embeds, and the starter bundle does not list this pack, so until a
build carries it the runner refuses the definition before any trial starts.

## History

- 0.1.0: first version. Notices move out of the core mailbox into this pack; questions moved to the core
  `ask` tool, and the Inbox page lists the open ones put to the reader. The core `MailboxItem` rows are
  not carried over.
