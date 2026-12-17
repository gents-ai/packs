---- MODULE SecurityScanTriage ----
\* lean: none
\* crates: none
\* models: Packs.SecurityScan.placement, Packs.SecurityScan.triage
\* paths: packs/experimental/security_scan

\* The security_scan pre-scan (the secscan plugin's `format_payload`) triages
\* the files that carry candidates into the payload an agent reads. The files
\* arrive in ranked order (best noise tier first), each with evidence of some
\* size, and the payload has a cap. A file keeps its evidence (`full`) or is
\* demoted to a line naming its path and slugs (`inventory`). `Placement`
\* restates `Packs.SecurityScan.placement`, and the walk restates
\* `Packs.SecurityScan.triage`. Whatever sizes the files have, evidence stays
\* within the cap, and no file shows evidence after a better-ranked file lost
\* its own: an agent that reads only the evidence reads the best-ranked files.
\*
\* Safeguards, each removed by one constant:
\*   Latched  a demotion demotes every later file; without it a small
\*            low-ranked file keeps evidence a better-ranked file was denied;
\*   Capped   evidence is kept only while it fits; without it the payload
\*            outgrows its cap.

EXTENDS Naturals, Sequences

CONSTANTS FileCount, Sizes, Budget, Latched, Capped

VARIABLES placed, used, overflowed
vars == <<placed, used, overflowed>>

Placement(wasOverflowed, fits) ==
  IF ~wasOverflowed /\ fits THEN "full" ELSE "inventory"

Init ==
  /\ placed = <<>>
  /\ used = 0
  /\ overflowed = FALSE

\* The next file in ranked order, with evidence of `size`.
Place(size) ==
  /\ Len(placed) < FileCount
  /\ LET fits == ~Capped \/ used + size <= Budget
         placement == Placement(Latched /\ overflowed, fits)
     IN /\ placed' = Append(placed, placement)
        /\ used' = IF placement = "full" THEN used + size ELSE used
        /\ overflowed' = (overflowed \/ placement = "inventory")

PlaceAny == \E size \in Sizes : Place(size)

Next == PlaceAny

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ placed \in Seq({"full", "inventory"})
  /\ Len(placed) <= FileCount
  /\ used \in Nat
  /\ overflowed \in BOOLEAN

\* The files that keep their evidence are a prefix of the ranked order.
EvidenceIsPrefix ==
  \A earlier, later \in 1..Len(placed) :
    (earlier < later /\ placed[later] = "full") => placed[earlier] = "full"

\* Evidence never pushes the payload past its cap.
WithinBudget == used <= Budget

\* The latch records exactly whether a file was demoted.
OverflowedIffDemoted ==
  overflowed <=> \E index \in 1..Len(placed) : placed[index] = "inventory"
====
