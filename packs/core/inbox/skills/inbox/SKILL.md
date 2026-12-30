# The inbox (`gents::inbox`)

The `inbox` tool leaves a notice for the people on this node: something they will want to know when they
next look, without stopping your work. It tells; it never asks.

## When to file a notice

- `finished`: long or background work is done and a person did not watch it happen (a nightly job, a
  report written to a folder, a run a trigger started).
- `failed`: work stopped on an error a person has to see, and you cannot fix it yourself.
- `flag`: something a person should look at when they can (a warning, an odd result, a limit nearly hit).

Do not file a notice for what you already said in the conversation the person is reading, and do not file
one per step: one notice per subject, kept current.

## One notice per subject

Pick a `key` that names the subject (`nightly-build`, `invoice-42`), not the event. Filing again with the
same key updates the open notice instead of adding another, so a failing job that fails again leaves one
notice that says so. Once a person dismisses it, the next filing opens a new one.

## Decisions go to `ask`

Never file a question. When you need a person to choose, approve or answer before you can go on, call the
`ask` tool: it files a question for the person who should answer, and the answer comes back to your
session. The inbox refuses a question, a list of options or a request for approval and points you at
`ask`.

A question you ask shows on the Inbox page of the person it is put to, under "Needs an answer", with a
link back to your session. They answer it there, in your session, not on the page, so do not file a
notice to point at your question.

## Who sees a notice

Every notice is readable by anyone who can read this node. Do not put secrets or another person's private
details in a title, summary or payload.
