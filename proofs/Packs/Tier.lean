/-! The two tiers a pack of this repository lives in (`packs/core`,
`packs/experimental`) and the one rule between them: a core pack depends only
on core packs, so installing a core pack never pulls in an experimental one. -/

namespace Packs.Tier

inductive Tier where
  | core
  | experimental
  deriving DecidableEq, Repr

/-- Whether a pack in tier `dependent` may declare a dependency on a pack in
tier `dependency`. -/
def mayDependOn : Tier → Tier → Bool
  | .core, .experimental => false
  | _, _ => true

theorem mayDependOn_refl (tier : Tier) : mayDependOn tier tier = true := by
  cases tier <;> rfl

/-- A core pack's dependencies are core. -/
theorem core_depends_only_on_core (dependency : Tier)
    (allowed : mayDependOn .core dependency = true) : dependency = .core := by
  cases dependency
  · rfl
  · cases allowed

/-- An experimental pack may depend on any pack. -/
theorem experimental_depends_on_any (dependency : Tier) :
    mayDependOn .experimental dependency = true := by
  cases dependency <;> rfl

/-- The rule holds along a dependency chain: what a pack may reach through an
allowed dependency, it may depend on directly. -/
theorem mayDependOn_trans (a b c : Tier)
    (first : mayDependOn a b = true) (second : mayDependOn b c = true) :
    mayDependOn a c = true := by
  revert first second
  cases a <;> cases b <;> cases c <;> decide

end Packs.Tier
