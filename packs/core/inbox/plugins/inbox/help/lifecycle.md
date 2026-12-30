What happens to a notice

- open: filed, and waiting for a person.
- acknowledged: a person has seen it, on the Inbox page.
- dismissed: a person on the Inbox page, or the Agent that filed it, cleared it.
- expired: nobody cleared it before expires_at; the pack marks it within a minute of that time.

A dismissed or expired notice is deleted 30 days after it closed; list and get no longer find it.

An Agent may change only the notices it filed:
- {"verb": "update", "notice_id": "...", "title"?, "summary"?, "payload"?, "kind"?, "expires_in_minutes"?}
  edits an open notice. A notice that is no longer open is refused; file again instead.
- {"verb": "dismiss", "notice_id": "..."} clears an open notice; one already closed is returned unchanged.
- {"verb": "delete", "notice_id": "..."} removes a notice for good. Prefer dismiss, which keeps the record.

Every change an Agent makes is recorded with the Agent, session and request that made it.
