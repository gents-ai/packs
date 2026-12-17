# inbox

Files notices for the people on this node and reads them back. A notice tells: `finished` (work is
done), `failed` (work stopped on an error) or `flag` (something needs a look). To ask a person to decide
something, call the `ask` tool; the inbox only tells.

- `file`: `{"verb": "file", "key": "nightly-build", "kind": "failed", "title": "...", "summary": "..."}`.
  Filing again with the same `key` updates its open notice instead of adding a second one.
- `list`: `{"verb": "list"}` lists open notices, newest first; `status` and `offset` page through the rest.
- `get`, `update`, `dismiss` and `delete` take the `notice_id` a file or list call returned; only the Agent
  that filed a notice may change it.

Your Agent, session and request are recorded by the host; never put them in a notice. A refusal is one
sentence in `refusal.message`; fix what it names, never repeat the call unchanged.

Help: `{"help": "topics"}` lists the topics (filing, reading, lifecycle); `{"help": "<topic>"}` returns one.
