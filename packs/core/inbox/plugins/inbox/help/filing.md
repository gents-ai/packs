Filing a notice

{"verb": "file", "key": "<subject>", "kind": "finished" | "failed" | "flag", "title": "<one line>",
 "summary"?: "<what happened>", "payload"?: "<detail>", "expires_in_minutes"?: 1..43200}

- key names the subject, not the event: nightly-build, invoice-42, disk-space. Keep it stable so a later
  filing about the same subject updates the open notice you filed under it (its kind, title, summary,
  payload and expiry) instead of adding a second notice. The receipt says filed: "created" or "updated" and gives notice_id.
- A notice about the same key that is no longer open (acknowledged, dismissed or expired) stays as it is;
  the next filing opens a new notice under the same key.
- kind defaults to flag. title is required. expires_in_minutes defaults to 10080 (7 days).
- The host records which Agent filed the notice and from which session and request. Never pass them.
- A notice never asks. A question, a set of options or a request for approval is refused: call the ask
  tool for those, and file a notice only to tell a person something.
