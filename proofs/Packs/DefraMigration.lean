namespace Packs.DefraMigration

/-- An upgrade can start only after the approved rewrite passes the original tests. -/
def canCopy (approved parity : Bool) : Bool := approved && parity

/-- Checkpointing follows the durable upsert. Replaying it keeps the same prefix. -/
def writtenPrefix (saved written : Nat) : Nat := max written (saved + 1)

def canPublish (saved total : Nat) (verified : Bool) : Bool :=
  decide (saved = total) && verified

theorem copyRequiresParity {approved parity : Bool}
    (h : canCopy approved parity = true) : approved = true ∧ parity = true := by
  simpa [canCopy] using h

theorem replayPreservesPrefix (saved written : Nat) :
    writtenPrefix saved (writtenPrefix saved written) = writtenPrefix saved written := by
  unfold writtenPrefix
  omega

theorem publishRequiresVerification {saved total : Nat} {verified : Bool}
    (h : canPublish saved total verified = true) : saved = total ∧ verified = true := by
  simpa [canPublish] using h

end Packs.DefraMigration
