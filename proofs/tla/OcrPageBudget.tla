---- MODULE OcrPageBudget ----
\* lean: none
\* crates: none
\* models: Packs.Ocr.emitDecision, Packs.Ocr.chargeBudget, Packs.Ocr.nextSelected
\* paths: packs/core/ocr

\* A caller reads one document with the ocr plugin by following the cursor:
\* each call offers the selected pages in order to its output budget and
\* returns where the next call continues. `Sizes[p]` is the bytes of page `p`,
\* `selected` the pages the request's `pages` option names, any set of them,
\* and `Cap` the `max_bytes` of one call. `EmitDecision` restates `Packs.Ocr.emitDecision`
\* (`ctx::Ctx::emit`), `Fits` the acceptance of `Packs.Ocr.chargeBudget`
\* (`model::Budget::charge`) and `NextSelected` `Packs.Ocr.nextSelected`
\* (`input::Options::next_selected`). Whatever the selection, no call returns more
\* than its budget, every call that stops has delivered something, each
\* selected page is delivered whole, once and in order, an unselected page is
\* never delivered, and the reading ends.
\*
\* Safeguards, each removed by one constant:
\*   Budgeted  a unit is added only when the budget takes its bytes; without
\*             it every unit is added and a call outgrows its budget.
\*   CutFirst  the first unit of a call that does not fit is cut at the
\*             budget and continued by the next call; without it the unit is
\*             left whole for the next call, which leaves it again.

EXTENDS Naturals, Sequences

CONSTANTS Sizes, Cap, Budgeted, CutFirst

ASSUME /\ Cap \in Nat \ {0}
       /\ \A p \in 1..Len(Sizes) : Sizes[p] \in Nat
       /\ Budgeted \in BOOLEAN /\ CutFirst \in BOOLEAN

VARIABLES
  selected,   \* the pages the request selects; the same in every call
  next,       \* the page the cursor points to; past the last page when done
  skip,       \* bytes of that page earlier calls delivered
  delivered,  \* bytes of each page delivered so far
  used,       \* bytes this call has charged to its budget
  emitted,    \* units this call has delivered
  full        \* this call took its last unit and returns
vars == <<selected, next, skip, delivered, used, emitted, full>>

Pages == 1..Len(Sizes)
Done == Len(Sizes) + 1

Min(set) == CHOOSE least \in set : \A other \in set : least <= other

\* The first selected page from `from` on, or `Done`.
NextSelected(pages, from) ==
  LET later == {p \in pages : p >= from}
  IN IF later = {} THEN Done ELSE Min(later)

Fits(bytes) == used + bytes <= Cap

EmitDecision(empty, fits, first) ==
  IF empty \/ fits THEN "added"
  ELSE IF first THEN "cut"
  ELSE "deferred"

Decision(rest) ==
  LET decided == EmitDecision(rest = 0, ~Budgeted \/ Fits(rest), emitted = 0)
  IN IF decided = "cut" /\ ~CutFirst THEN "deferred" ELSE decided

Init ==
  /\ selected \in SUBSET Pages
  /\ next = NextSelected(selected, 1)
  /\ skip = 0
  /\ delivered = [p \in Pages |-> 0]
  /\ used = 0
  /\ emitted = 0
  /\ full = FALSE

\* The call offers what is left of the page under the cursor to its budget.
Offer ==
  /\ next \in Pages
  /\ ~full
  /\ LET rest == Sizes[next] - skip
         room == Cap - used
     IN /\ UNCHANGED selected
        /\ CASE Decision(rest) = "added" ->
                  /\ delivered' = [delivered EXCEPT ![next] = @ + rest]
                  /\ used' = used + rest
                  /\ emitted' = emitted + 1
                  /\ next' = NextSelected(selected, next + 1)
                  /\ skip' = 0
                  /\ full' = FALSE
             \* Assumes each cut advances by positive bytes (`room > 0`); production also
             \* reserves JSON overhead and figure charges, which are not charged to `used` here.
             [] Decision(rest) = "cut" ->
                  /\ delivered' = [delivered EXCEPT ![next] = @ + room]
                  /\ used' = used + room
                  /\ emitted' = emitted + 1
                  /\ skip' = skip + room
                  /\ full' = TRUE
                  /\ UNCHANGED next
             [] Decision(rest) = "deferred" ->
                  /\ full' = TRUE
                  /\ UNCHANGED <<next, skip, delivered, used, emitted>>

\* The call returns its cursor and the caller calls again with it.
Return ==
  /\ full
  /\ used' = 0
  /\ emitted' = 0
  /\ full' = FALSE
  /\ UNCHANGED <<selected, next, skip, delivered>>

Next == Offer \/ Return

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

WithinBudget == used <= Cap

\* A call that stops before the end of the document has delivered something.
CallsProgress == full => emitted > 0

\* Pages before the cursor are whole when selected, the page under it holds
\* what `skip` says, and nothing else was delivered.
InOrderOnce ==
  \A p \in Pages :
    /\ delivered[p] <= Sizes[p]
    /\ p \notin selected => delivered[p] = 0
    /\ (p < next /\ p \in selected) => delivered[p] = Sizes[p]
    /\ p = next => delivered[p] = skip
    /\ p > next => delivered[p] = 0

Finishes == <>(next = Done)
====
