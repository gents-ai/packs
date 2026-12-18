---- MODULE DefraMigration ----
\* lean: none
\* crates: none
\* models: Packs.DefraMigration.canCopy, Packs.DefraMigration.writtenPrefix, Packs.DefraMigration.canPublish
\* paths: packs/experimental/defra_migration

\* A stable source has two rows. A crash loses the volatile cursor, but
\* preserves durable writes and the last atomic checkpoint. Rewriting a
\* row by the same key leaves the durable prefix unchanged.
EXTENDS Naturals
CONSTANT RequireParity, RequireVerification, Idempotent
VARIABLES approved, parity, saved, written, pending, verified, published
vars == <<approved, parity, saved, written, pending, verified, published>>

Init == /\ approved = FALSE /\ parity = FALSE /\ pending = FALSE /\ verified = FALSE /\ published = FALSE
        /\ saved = 0 /\ written = 0

Approve == /\ approved = FALSE /\ approved' = TRUE
           /\ UNCHANGED <<parity, saved, written, pending, verified, published>>
Pass == /\ approved /\ parity = FALSE /\ parity' = TRUE
        /\ UNCHANGED <<approved, saved, written, pending, verified, published>>
Write == /\ approved /\ (parity \/ ~RequireParity) /\ pending = FALSE /\ saved < 2
         /\ pending' = TRUE
         /\ written' = IF Idempotent THEN saved + 1 ELSE written + 1
         /\ UNCHANGED <<approved, parity, saved, verified, published>>
Checkpoint == /\ pending /\ saved' = saved + 1 /\ pending' = FALSE
              /\ UNCHANGED <<approved, parity, written, verified, published>>
Crash == /\ pending /\ pending' = FALSE
         /\ UNCHANGED <<approved, parity, saved, written, verified, published>>
Verify == /\ saved = 2 /\ written = 2 /\ verified = FALSE /\ verified' = TRUE
          /\ UNCHANGED <<approved, parity, saved, written, pending, published>>
Publish == /\ saved = 2 /\ (verified \/ ~RequireVerification) /\ published = FALSE /\ published' = TRUE
           /\ UNCHANGED <<approved, parity, saved, written, pending, verified>>
Next == Approve \/ Pass \/ Write \/ Checkpoint \/ Crash \/ Verify \/ Publish
Spec == Init /\ [][Next]_vars

ApprovedRewrite == written > 0 => approved /\ parity
NoDuplicate == saved <= written /\ written <= saved + 1
VerifiedCutover == published => verified /\ saved = 2 /\ written = 2
====
