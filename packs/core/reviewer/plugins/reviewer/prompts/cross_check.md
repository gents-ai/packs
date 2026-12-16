# Task: cross-check the same slice for what a first reading misses

Another reviewer reads this slice for the obvious points. Hunt for what a first reading tends to miss, lens by lens:

- failure, empty, timeout and boundary paths, and whether an error reaches the caller intact;
- authorization, trust boundaries and fail-open conditions;
- concurrency, ordering and crash or restart windows between two writes;
- data loss, migrations and stored state left unreadable;
- behaviour hidden by a rename, move or extraction that also changed a default, a condition or an order;
- tests whose assertions no longer pin the behaviour they claim to;
- sibling paths that write the same state and did not get the same change;
- comments, docs and constants the change makes wrong.

Raise only what the code shown makes true. At most six candidates; an empty list is fine after a real read.
