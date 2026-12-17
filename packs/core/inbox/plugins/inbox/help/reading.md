Reading notices

- {"verb": "list"} returns up to 20 open notices, newest first, as notices: [{notice_id, key, kind, title,
  summary, status, agent_did, session_id, expires_at, created_at, updated_at}].
- status: open (default), acknowledged, dismissed, expired or all. limit: 1 to 100.
- A page with more after it carries next_offset; call list again with offset set to it and every other
  field unchanged.
- {"verb": "get", "notice_id": "..."} returns one notice with its payload.
- Every notice on the node is listed, whichever Agent filed it: anyone who can read the node can read the
  inbox.
