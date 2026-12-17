import Proofs.Conformance.Family

/-! The decisions of the `security_scan` pack's `secscan` pre-scan plugin
(`packs/experimental/security_scan/plugins/secscan`): which input it accepts,
which matchers run on a file, which files it reports, how candidates rank by
noise tier, and which files keep their evidence under the payload cap. Each
`conformance_function` is replayed over its whole domain by the plugin's
`cargo test` against the Rust that takes the decision. -/

namespace Packs.SecurityScan

/-! ## Input -/

/-- What `run` scans. -/
inductive InputMode where
  | root
  | files
  | rejected
  deriving DecidableEq, Repr, Lean.ToJson

/-- The input names exactly one of `root` and `files`. -/
@[conformance_function]
def inputMode (hasRoot hasFiles : Bool) : InputMode :=
  match hasRoot, hasFiles with
  | true, false => .root
  | false, true => .files
  | _, _ => .rejected

/-- The filesystem is read only when the caller named a root and no files. -/
theorem root_iff (hasRoot hasFiles : Bool) :
    inputMode hasRoot hasFiles = .root ↔ (hasRoot = true ∧ hasFiles = false) := by
  cases hasRoot <;> cases hasFiles <;> decide

/-! ## Rule filtering -/

/-- A scanned path's extension against one matcher's extension list. -/
inductive Extension where
  | absent
  | listed
  | unlisted
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a matcher runs on a file (`admits_extension`). `gated`: the
matcher lists extensions. -/
@[conformance_function]
def admitsExtension (gated : Bool) (extension : Extension) : Bool :=
  match gated, extension with
  | false, _ => true
  | true, .listed => true
  | true, _ => false

/-- A gated matcher never runs outside its extension list. -/
theorem gated_admits_only_listed (extension : Extension)
    (admitted : admitsExtension true extension = true) : extension = .listed := by
  revert admitted
  cases extension <;> decide

/-- An ungated matcher runs on every file. -/
theorem ungated_admits_all (extension : Extension) : admitsExtension false extension = true := rfl

/-! ## File admission -/

/-- A file's size against the 1 MiB cap. -/
inductive FileSize where
  | within
  | atCap
  | over
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a scanned file is reported (`scan_files`): it is within the cap
and a matcher fired on it. -/
@[conformance_function]
def fileReported (size : FileSize) (hasMatch : Bool) : Bool :=
  match size, hasMatch with
  | .over, _ => false
  | _, hasMatch => hasMatch

/-- Every reported file carries a candidate. -/
theorem reported_has_match (size : FileSize) (hasMatch : Bool)
    (reported : fileReported size hasMatch = true) : hasMatch = true := by
  revert reported
  cases size <;> cases hasMatch <;> decide

/-- A file over the cap is never reported. -/
theorem over_cap_is_skipped (hasMatch : Bool) : fileReported .over hasMatch = false := rfl

/-! ## Noise tiers -/

/-- How much a matcher's hits can be trusted, most first. -/
inductive NoiseTier where
  | precise
  | normal
  | noisy
  deriving DecidableEq, Repr, Lean.ToJson

def NoiseTier.rank : NoiseTier → Nat
  | .precise => 0
  | .normal => 1
  | .noisy => 2

/-- Whether a file whose best tier is `first` sorts no later than one whose
best tier is `second` (`NoiseTier`'s order). -/
@[conformance_function]
def tierPrecedes (first second : NoiseTier) : Bool :=
  decide (first.rank ≤ second.rank)

theorem tierPrecedes_total (first second : NoiseTier) :
    tierPrecedes first second = true ∨ tierPrecedes second first = true := by
  cases first <;> cases second <;> decide

theorem tierPrecedes_trans (a b c : NoiseTier)
    (first : tierPrecedes a b = true) (second : tierPrecedes b c = true) :
    tierPrecedes a c = true := by
  revert first second
  cases a <;> cases b <;> cases c <;> decide

theorem tierPrecedes_antisymm (a b : NoiseTier)
    (forward : tierPrecedes a b = true) (backward : tierPrecedes b a = true) : a = b := by
  revert forward backward
  cases a <;> cases b <;> decide

/-- Precise evidence sorts ahead of everything. -/
theorem precise_precedes_all (tier : NoiseTier) : tierPrecedes .precise tier = true := by
  cases tier <;> decide

set_option linter.unusedVariables false in
/-- A file's best tier (`best_tier`), from the tiers its candidates carry; a
file without candidates sorts last, so `hasNoisy` decides nothing. -/
@[conformance_function]
def bestTier (hasPrecise hasNormal hasNoisy : Bool) : NoiseTier :=
  if hasPrecise then .precise
  else if hasNormal then .normal
  else .noisy

/-- Whether a file with the given tiers carries a candidate of `tier`. -/
def carries (hasPrecise hasNormal hasNoisy : Bool) : NoiseTier → Bool
  | .precise => hasPrecise
  | .normal => hasNormal
  | .noisy => hasNoisy

/-- The best tier is one the file carries, when it carries any. -/
theorem bestTier_is_carried (hasPrecise hasNormal hasNoisy : Bool)
    (some : (hasPrecise || hasNormal || hasNoisy) = true) :
    carries hasPrecise hasNormal hasNoisy (bestTier hasPrecise hasNormal hasNoisy) = true := by
  revert some
  cases hasPrecise <;> cases hasNormal <;> cases hasNoisy <;> decide

/-- No candidate of the file is in a better tier than its best tier. -/
theorem bestTier_precedes_carried (hasPrecise hasNormal hasNoisy : Bool) (tier : NoiseTier)
    (carried : carries hasPrecise hasNormal hasNoisy tier = true) :
    tierPrecedes (bestTier hasPrecise hasNormal hasNoisy) tier = true := by
  revert carried
  cases hasPrecise <;> cases hasNormal <;> cases hasNoisy <;> cases tier <;> decide

/-! ## Evidence under the payload cap -/

/-- What the payload holds for one file: its matched lines, or its path and
slugs only. -/
inductive Placement where
  | full
  | inventory
  deriving DecidableEq, Repr, Lean.ToJson

/-- Where `format_payload` places the next file. `overflowed`: an earlier file
was demoted. `fits`: the payload with this file's evidence stays within the
cap. -/
@[conformance_function]
def placement (overflowed fits : Bool) : Placement :=
  if !overflowed && fits then .full else .inventory

theorem full_iff (overflowed fits : Bool) :
    placement overflowed fits = .full ↔ (overflowed = false ∧ fits = true) := by
  cases overflowed <;> cases fits <;> decide

/-- The placements of files of the given evidence sizes, taken in ranked order,
from a payload already `used` long. A demotion latches: the payload size no
longer decides anything after it. -/
def triage (budget : Nat) : Nat → Bool → List Nat → List Placement
  | _, _, [] => []
  | used, overflowed, size :: rest =>
    if placement overflowed (decide (used + size ≤ budget)) = .full then
      .full :: triage budget (used + size) false rest
    else
      .inventory :: triage budget used true rest

/-- Every file is placed: none is dropped from the payload. -/
theorem triage_length (budget : Nat) (sizes : List Nat) (used : Nat) (overflowed : Bool) :
    (triage budget used overflowed sizes).length = sizes.length := by
  induction sizes generalizing used overflowed with
  | nil => rfl
  | cons size rest ih =>
    unfold triage
    split <;> simp [ih]

/-- After a demotion every remaining file is inventory only. -/
theorem triage_overflowed (budget : Nat) (sizes : List Nat) (used : Nat) :
    triage budget used true sizes = List.replicate sizes.length .inventory := by
  induction sizes generalizing used with
  | nil => rfl
  | cons size rest ih =>
    unfold triage
    simp [placement, ih, List.replicate_succ]

/-- The files that keep their evidence are a prefix of the ranked order: no
file shows evidence after a better-ranked file lost its own. -/
theorem triage_evidence_is_prefix (budget : Nat) (sizes : List Nat) (used : Nat)
    (overflowed : Bool) :
    ∃ kept, kept ≤ sizes.length ∧
      triage budget used overflowed sizes =
        List.replicate kept .full ++ List.replicate (sizes.length - kept) .inventory := by
  induction sizes generalizing used overflowed with
  | nil => exact ⟨0, Nat.le_refl _, rfl⟩
  | cons size rest ih =>
    unfold triage
    split
    · obtain ⟨kept, bound, shape⟩ := ih (used + size) false
      refine ⟨kept + 1, by simp; omega, ?_⟩
      simp [shape, List.replicate_succ]
    · refine ⟨0, Nat.zero_le _, ?_⟩
      simp [triage_overflowed, List.replicate_succ]

/-- The evidence the placements keep, by size. -/
def evidence : List Placement → List Nat → Nat
  | .full :: placements, size :: sizes => size + evidence placements sizes
  | .inventory :: placements, _ :: sizes => evidence placements sizes
  | _, _ => 0

/-- Evidence never pushes the payload past the cap. -/
theorem triage_within_budget (budget : Nat) (sizes : List Nat) (used : Nat) (overflowed : Bool)
    (within : used ≤ budget) :
    used + evidence (triage budget used overflowed sizes) sizes ≤ budget := by
  induction sizes generalizing used overflowed with
  | nil => simpa [triage, evidence] using within
  | cons size rest ih =>
    unfold triage
    split
    · rename_i placed
      have fits : used + size ≤ budget := by
        have := (full_iff overflowed (decide (used + size ≤ budget))).mp placed
        simpa using this.2
      have := ih (used + size) false fits
      simp only [evidence]
      omega
    · simpa [evidence] using ih used true within

end Packs.SecurityScan
