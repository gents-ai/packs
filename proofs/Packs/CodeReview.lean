import Proofs.Conformance.Family

/-! The decisions of the `code_review` pack's `review_changes` job plugin
(`packs/experimental/code_review/plugins/review_changes`): whether a run may
start, what a step does with the spawns it still owes, how one child's reply is
judged, which scan candidates are kept, and what a verifier's verdict makes of
a candidate. Each function is replayed over its whole domain by the plugin's
`cargo test` against the Rust that takes the decision. -/

namespace Packs.CodeReview

/-! ## Starting a run -/

def lenses : Nat := 4
def maxVerify : Nat := 16

/-- The agents one review may spawn: recon, one scan per lens, the verifiers
and triage. -/
def agentsNeeded (lenses maxVerify : Nat) : Nat := 1 + lenses + maxVerify + 1

def minBudget : Nat := agentsNeeded lenses maxVerify

theorem minBudget_eq : minBudget = 22 := rfl

structure BudgetInput where
  lenses : Nat
  maxVerify : Nat
  deriving Lean.ToJson

/-- The one case the plugin ships: its lens count and verifier cap, and the
least `agent_budget` that covers them (`review::MIN_BUDGET`). -/
@[conformance_family]
def minimumBudget : Conformance.Family BudgetInput Nat where
  inputs := [⟨lenses, maxVerify⟩]
  model := fun i => agentsNeeded i.lenses i.maxVerify

theorem minimumBudget_is_minBudget :
    minimumBudget.inputs.map minimumBudget.model = [minBudget] := rfl

/-- What step 0 does with the call's budget (`Ctx::step0`). -/
inductive Start where
  | reject
  | pauseBudget
  | pauseSpawns
  | recon
  deriving DecidableEq, Repr, Lean.ToJson

/-- `budgetInRange`: `agent_budget` is within the plugin's bounds.
`budgetCovers`: it is at least `minBudget`. `spawnsCover`: so is the host's
remaining spawn ceiling. -/
@[conformance_function]
def startDecision (budgetInRange budgetCovers spawnsCover : Bool) : Start :=
  if !budgetInRange then .reject
  else if !budgetCovers then .pauseBudget
  else if !spawnsCover then .pauseSpawns
  else .recon

/-- No agent is spawned for a review the budget cannot finish. -/
theorem recon_requires_full_budget (budgetInRange budgetCovers spawnsCover : Bool)
    (started : startDecision budgetInRange budgetCovers spawnsCover = .recon) :
    budgetInRange = true ∧ budgetCovers = true ∧ spawnsCover = true := by
  revert started
  cases budgetInRange <;> cases budgetCovers <;> cases spawnsCover <;> decide

/-- A budget outside the bounds is refused whatever else holds. -/
theorem out_of_range_is_rejected (budgetCovers spawnsCover : Bool) :
    startDecision false budgetCovers spawnsCover = .reject := rfl

/-! ## Spawning under the live ceiling -/

/-- What `Ctx::spawn_or_wait` does with the spawns a phase still owes. -/
inductive SpawnAction where
  | wait
  | spawn
  | pause
  deriving DecidableEq, Repr, Lean.ToJson

/-- `hasPending`: the phase owes a spawn. `hasRoom`: the live ceiling and the
remaining spawn budget allow at least one. `hasLive`: some child is running. -/
@[conformance_function]
def spawnAction (hasPending hasRoom hasLive : Bool) : SpawnAction :=
  if !hasPending then .wait
  else if hasRoom then .spawn
  else if hasLive then .wait
  else .pause

/-- A spawn is only ever issued inside the ceiling. -/
theorem spawn_requires_room (hasPending hasRoom hasLive : Bool)
    (spawned : spawnAction hasPending hasRoom hasLive = .spawn) :
    hasPending = true ∧ hasRoom = true := by
  revert spawned
  cases hasPending <;> cases hasRoom <;> cases hasLive <;> decide

/-- The run pauses exactly when it owes a spawn it can never issue: no room
and no running child whose end could free some. -/
theorem pause_iff_stuck (hasPending hasRoom hasLive : Bool) :
    spawnAction hasPending hasRoom hasLive = .pause ↔
      (hasPending = true ∧ hasRoom = false ∧ hasLive = false) := by
  cases hasPending <;> cases hasRoom <;> cases hasLive <;> decide

/-- A step that waits with a spawn still owed has a running child to wait on. -/
theorem owed_wait_has_live_child (hasRoom hasLive : Bool)
    (waits : spawnAction true hasRoom hasLive = .wait) : hasLive = true := by
  revert waits
  cases hasRoom <;> cases hasLive <;> decide

/-! ## Judging a child's reply -/

/-- How `Ctx::judge_fresh` judges one terminal child against its output
schema. -/
inductive Reply where
  | notSucceeded
  | unreadable
  | truncated
  | accepted
  | correct
  | gaveUp
  deriving DecidableEq, Repr, Lean.ToJson

/-- `completed`: the child ended `completed`. `readable`: the host returned its
text. `truncated`: the text was cut at `result_bytes`. `valid`: the reply's
json block conforms to the schema. `exhausted`: every correction was sent. -/
@[conformance_function]
def replyJudgement (completed readable truncated valid exhausted : Bool) : Reply :=
  if !completed then .notSucceeded
  else if !readable then .unreadable
  else if truncated then .truncated
  else if valid then .accepted
  else if exhausted then .gaveUp
  else .correct

/-- A reply is used only when it is whole and conforms. -/
theorem accepted_iff (completed readable truncated valid exhausted : Bool) :
    replyJudgement completed readable truncated valid exhausted = .accepted ↔
      (completed = true ∧ readable = true ∧ truncated = false ∧ valid = true) := by
  cases completed <;> cases readable <;> cases truncated <;> cases valid <;> cases exhausted <;> decide

/-- Corrections are bounded: none is sent once they are exhausted. -/
theorem no_correction_once_exhausted (completed readable truncated valid : Bool) :
    replyJudgement completed readable truncated valid true ≠ .correct := by
  cases completed <;> cases readable <;> cases truncated <;> cases valid <;> decide

/-- A correction goes only to a child whose whole reply was read and refused. -/
theorem correct_requires_read_reply (completed readable truncated valid exhausted : Bool)
    (corrected : replyJudgement completed readable truncated valid exhausted = .correct) :
    completed = true ∧ readable = true ∧ truncated = false ∧ valid = false := by
  revert corrected
  cases completed <;> cases readable <;> cases truncated <;> cases valid <;> cases exhausted <;> decide

/-! ## Keeping scan candidates -/

/-- Whether `select_candidates` keeps one candidate of a usable scan.
`pathChanged`: its path is one the change touches. `confident`: its confidence
is at least the floor. `underCap`: the lens has kept fewer than its cap.
`fresh`: no kept candidate has its finding id. -/
@[conformance_function]
def candidateAdmitted (pathChanged confident underCap fresh : Bool) : Bool :=
  pathChanged && confident && underCap && fresh

/-- A kept candidate names a changed path with confidence, within the cap,
once. -/
theorem admitted_iff (pathChanged confident underCap fresh : Bool) :
    candidateAdmitted pathChanged confident underCap fresh = true ↔
      (pathChanged = true ∧ confident = true ∧ underCap = true ∧ fresh = true) := by
  cases pathChanged <;> cases confident <;> cases underCap <;> cases fresh <;> decide

/-! ## Reading a verdict -/

/-- The verdict a usable verification holds for one candidate: none, or its
`verdict` word. -/
inductive Verdict where
  | missing
  | confirmed
  | refuted
  | other
  deriving DecidableEq, Repr, Lean.ToJson

/-- Where `verify_groups` counts a candidate. -/
inductive Outcome where
  | confirmed
  | refuted
  | unverified
  deriving DecidableEq, Repr, Lean.ToJson

/-- `confident`: the verdict's confidence is at least the floor.
`hasEvidence`: its evidence is not blank. -/
@[conformance_function]
def verdictOutcome (verdict : Verdict) (confident hasEvidence : Bool) : Outcome :=
  match verdict, confident, hasEvidence with
  | .confirmed, true, true => .confirmed
  | .refuted, _, _ => .refuted
  | _, _, _ => .unverified

/-- A finding is reported only on a confident `confirmed` verdict that shows
its evidence. -/
theorem confirmed_iff (verdict : Verdict) (confident hasEvidence : Bool) :
    verdictOutcome verdict confident hasEvidence = .confirmed ↔
      (verdict = .confirmed ∧ confident = true ∧ hasEvidence = true) := by
  cases verdict <;> cases confident <;> cases hasEvidence <;> decide

/-- A candidate is dropped as refuted only when the verifier said so: a weak
or unevidenced confirmation stays visible as unverified. -/
theorem refuted_iff (verdict : Verdict) (confident hasEvidence : Bool) :
    verdictOutcome verdict confident hasEvidence = .refuted ↔ verdict = .refuted := by
  cases verdict <;> cases confident <;> cases hasEvidence <;> decide

/-- A candidate with no verdict is never confirmed and never dropped. -/
theorem missing_is_unverified (confident hasEvidence : Bool) :
    verdictOutcome .missing confident hasEvidence = .unverified := by
  cases confident <;> cases hasEvidence <;> rfl

end Packs.CodeReview
