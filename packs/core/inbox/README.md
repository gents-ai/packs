# inbox pack

An inbox of notices. An Agent files a notice when a person will want to know something later: a job
finished, a run failed, a result needs a look. Filing again about the same subject updates the open notice
instead of adding another, a page lists what is open, and a notice nobody clears expires on its own.

The pack is optional: nothing in Gents needs it, and a node without it simply has no inbox. Questions are
not its job. When an Agent needs a person to decide, approve or answer, it calls the core `ask` tool, which
files a question for the right person and brings the answer back to its session; the inbox refuses
anything that looks like a question and names `ask` instead.

| Part | What it is |
| --- | --- |
| `Notice` (`schemas/notice.graphql`) | the pack's own collection, one document per notice |
| `inbox` plugin | the model tool: `file`, `list`, `get`, `update`, `dismiss`, `delete` and `help` |
| `inbox_expiry` plugin | a background actor that marks open notices past their expiry as `expired` once a minute |
| Inbox page (`ux/inbox/`) | lists notices, newest first, with the number open, and opens a notice's session |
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
what to change. A notice id is `<key>#<n>`: the n-th notice filed under that key on the node.

## Authority

The `inbox` plugin has no folder, network or environment access. Its `data` grant lets it query, insert,
update and delete `Notice` documents and nothing else, as the Agent that calls it. The host stamps three
fields on every write: `agent_did` (the calling Agent), `session_id` and `request_id` (the session and
request the call came from), so a notice always says who last filed or changed it and from where; the model
cannot set them. An Agent may update, dismiss or delete only notices whose `agent_did` is its own.

The `inbox_expiry` actor queries open notices whose `expires_at` has passed and sets their `status` to
`expired` and `updated_at`; it writes nothing else. It runs as the node's own identity, imports only
`host_call`, and wakes every 60 seconds.

## Who can read notices

`Notice` is bound to no policy: anyone who can read the node can read every notice, whichever Agent filed
it and whomever it is about. Keep secrets and other people's private details out of titles, summaries and
payloads. A notice is for the people of the node, not for one named person; a pack cannot address a
notice to one person today.

## The Inbox page

The page lists the node's notices, open first and newest first, shows how many are open in its heading,
and opens the session a notice came from on the same node. It reads through its one surface,
`inbox-page`, whose only tool is the `list_notices` query, so it can change nothing.

Acknowledging and dismissing from the page are not available yet. A page writes only through create and
upsert entries, and an upsert updates only a document its own writer signed, while a notice is signed by
the Agent that filed it. The desktop also draws no count on a pack page's navigation entry, so the
number of open notices is shown on the page itself.

## Lifecycle

`open` when filed; `acknowledged` once a person has seen it; `dismissed` when a person or the filing Agent
clears it; `expired` when nobody cleared it before `expires_at`. A filing whose key has no open notice
starts a new one, so the history of a subject stays readable with `{"verb": "list", "status": "all"}`.

## Validation

`make test-inbox GENTS=<gents>` builds the pack, runs every plugin case, checks the manifest and texts
(`tests/content.json`), installs and removes the pack in a fresh home (`tests/install.json`) and runs the
page's unit check (`tests/page_test.mjs`). `cargo test` in each plugin folder runs the decisions natively,
including every `plugins/inbox/tests/*.json` case.

## History

- 0.1.0: first version. Notices move out of the core mailbox into this pack; questions moved to the core
  `ask` tool. The core `MailboxItem` rows are not carried over.
