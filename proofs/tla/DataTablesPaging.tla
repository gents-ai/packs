---- MODULE DataTablesPaging ----
\* lean: none
\* crates: none
\* models: Packs.DataTables.pageFull, Packs.DataTables.nextOffset, Packs.DataTables.cursorStep
\* paths: packs/core/data_tables

\* A caller reads the result of one query from the data_tables plugin page by
\* page, passing back the cursor of each page, while the owner of the data
\* files changes them between calls. A call reads the rows after its offset
\* one at a time until the page is full or the result ends. `PageFull`
\* restates `Packs.DataTables.pageFull`, `NextOffset` restates
\* `Packs.DataTables.nextOffset` and `CursorStep` restates
\* `Packs.DataTables.cursorStep` for a call that settles no types. Whatever
\* the order of calls and changes, no page is over its limits, the rows the
\* caller holds are the first rows of one state of the data with none repeated
\* or skipped, and the caller reaches the end of the result.
\*
\* Safeguards, each removed by one constant:
\*   Bounded        a page takes a row only while it is not full; without it a
\*                  call returns every remaining row.
\*   Fingerprinted  a cursor is honored only over the data it was made from;
\*                  without it a call resumes at the offset over other data.

EXTENDS Naturals, Sequences

CONSTANTS
  Sizes,          \* the bytes of each row of the result, in its order
  MaxRows,        \* the most rows of a page
  MaxBytes,       \* the bytes at which a page that holds a row is full
  Versions,       \* how many states the data goes through
  Bounded,
  Fingerprinted

VARIABLES
  version,        \* the state of the data
  cursor,         \* the cursor the caller holds
  got,            \* the rows the caller has read since it last started
  chain,          \* the state of the data when it last started
  phase,          \* "idle" between calls, "reading" inside one, "done"
  offset,         \* the rows before the page being read
  rows,           \* the rows on the page being read
  bytes           \* their bytes
vars == <<version, cursor, got, chain, phase, offset, rows, bytes>>

Total == Len(Sizes)
NoCursor == [held |-> FALSE, version |-> 0, offset |-> 0]

PageFull(r, b) == r = MaxRows \/ (r # 0 /\ b >= MaxBytes)

NextOffset(o, r) == o + r

CursorState ==
  IF ~cursor.held THEN "absent"
  ELSE IF ~Fingerprinted \/ cursor.version = version THEN "current"
  ELSE "stale"

CursorStep ==
  CASE CursorState = "absent" -> "start"
    [] CursorState = "current" -> "resume"
    [] CursorState = "stale" -> "refuse"

Init ==
  /\ version = 1
  /\ cursor = NoCursor
  /\ got = <<>>
  /\ chain = 1
  /\ phase = "idle"
  /\ offset = 0
  /\ rows = 0
  /\ bytes = 0

\* The owner of the files changes them.
\* Assumes every edit is detected (each bumps `version`); production fingerprints a
\* large file from samples of it, so an edit outside the samples is not modeled here.
Change ==
  /\ phase = "idle"
  /\ version < Versions
  /\ version' = version + 1
  /\ UNCHANGED <<cursor, got, chain, phase, offset, rows, bytes>>

\* The caller calls with the cursor it holds. A refused cursor is dropped: the
\* caller is told to start again without one.
Call ==
  /\ phase = "idle"
  /\ rows' = 0
  /\ bytes' = 0
  /\ \/ /\ CursorStep = "start"
        /\ offset' = 0
        /\ chain' = version
        /\ got' = <<>>
        /\ phase' = "reading"
        /\ UNCHANGED cursor
     \/ /\ CursorStep = "resume"
        /\ offset' = cursor.offset
        /\ phase' = "reading"
        /\ UNCHANGED <<cursor, chain, got>>
     \/ /\ CursorStep = "refuse"
        /\ cursor' = NoCursor
        /\ UNCHANGED <<chain, got, phase, offset>>
  /\ UNCHANGED version

\* The call puts the next row on the page.
Take ==
  /\ phase = "reading"
  /\ offset + rows < Total
  /\ Bounded => ~PageFull(rows, bytes)
  /\ rows' = rows + 1
  /\ bytes' = bytes + Sizes[offset + rows + 1]
  /\ got' = Append(got, <<version, offset + rows + 1>>)
  /\ UNCHANGED <<version, cursor, chain, phase, offset>>

\* The call returns its page: with a cursor when rows remain, else as the last.
Return ==
  /\ phase = "reading"
  /\ \/ /\ offset + rows < Total
        /\ Bounded /\ PageFull(rows, bytes)
        /\ cursor' = [held |-> TRUE, version |-> version, offset |-> NextOffset(offset, rows)]
        /\ phase' = "idle"
     \/ /\ offset + rows >= Total
        /\ cursor' = NoCursor
        /\ phase' = "done"
  /\ UNCHANGED <<version, got, chain, offset, rows, bytes>>

Next == Change \/ Call \/ Take \/ Return

Spec == Init /\ [][Next]_vars /\ WF_vars(Call) /\ WF_vars(Take) /\ WF_vars(Return)

\* No page is over the row limit, and a page of several rows was under the
\* byte limit before its last row.
PageBounded ==
  /\ rows <= MaxRows
  /\ rows > 1 => bytes - Sizes[offset + rows] < MaxBytes

\* The rows the caller holds are the first rows of the data as it was when the
\* caller started, each once and in order.
ChainExact == got = [i \in 1..Len(got) |-> <<chain, i>>]

\* Between calls a cursor names the row after the last one the caller holds,
\* and a page that has a next page holds a row.
CursorIsPlace ==
  phase = "idle" /\ cursor.held => cursor.offset = Len(got) /\ cursor.offset > 0

\* A caller told there are no more rows holds the whole result.
Complete == phase = "done" => Len(got) = Total

\* The caller reaches the end of the result.
Finishes == <>(phase = "done")
====
