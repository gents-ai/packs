import Proofs.Conformance.Family

/-! The `workflow` plugin of `packs/core/dynamic_workflows`
(`plugins/workflow/source/lib.rs`): what one job step ends with, the agent
budget its pin names, and the contract that pin gives the host that starts
the children. -/

namespace Packs.DynamicWorkflows

open Lean Conformance

/-- What the `run_script` host import answered. -/
inductive HostAnswer where
  | output
  | noScript
  | engineFailed
  | badInput
  | tooLarge
  deriving DecidableEq, Repr, ToJson

/-- What `step_with` ends a job step with. -/
inductive StepOutcome where
  /-- `workflow_invalid_input`: the call carries no script. -/
  | invalidNoScript
  /-- `workflow_invalid_input`: the run would start children but names no handle. -/
  | invalidNoHandle
  /-- The script's output, with any pin it carries named after the script. -/
  | passThrough
  /-- The script's output with this plugin's pin added. -/
  | stampPin
  /-- The plugin exits non-zero with the host's message. -/
  | trap
  deriving DecidableEq, Repr, ToJson

/-- The budget a run pins when its call names none. -/
def defaultAgentBudget : Nat := 8

/-- The bounds the tool's input schema puts on `agent_budget`. -/
def minAgentBudget : Nat := 1
def maxAgentBudget : Nat := 1024

/-- The plugin pins a run itself only on step 0 (no pin in the input), when
the output starts children and carries no pin of its own. -/
def needsPin (spawns pinned step0 : Bool) : Bool :=
  spawns && !pinned && step0

/-- One job step. `scriptPresent`: the call has a non-empty `script`;
`spawns`: the output's `effects.spawn` is non-empty; `pinned`: the output
carries `effects.pin`; `step0`: the input has no pin; `handlePresent`: the
call's `args.handle` is a non-empty string. -/
@[conformance_function]
def stepOutcome (scriptPresent : Bool) (hostAnswer : HostAnswer)
    (spawns pinned step0 handlePresent : Bool) : StepOutcome :=
  if !scriptPresent then .invalidNoScript else
  match hostAnswer with
  | .noScript => .invalidNoScript
  | .engineFailed | .badInput | .tooLarge => .trap
  | .output =>
    if needsPin spawns pinned step0 then
      if handlePresent then .stampPin else .invalidNoHandle
    else .passThrough

/-- The agent budget of the plugin's pin: the call's, or the default. -/
def pinBudget (named : Option Nat) : Nat :=
  named.getD defaultAgentBudget

structure BudgetInput where
  named : Option Nat
  deriving ToJson

/-- No budget, the schema's bounds, the default and the shipped spawn ceiling. -/
@[conformance_family]
def pinnedBudget : Family BudgetInput Nat where
  inputs := [⟨none⟩, ⟨some 1⟩, ⟨some 2⟩, ⟨some 8⟩, ⟨some 64⟩, ⟨some 1024⟩]
  model := fun i => pinBudget i.named

/-- Whether a run that pinned `budget` and has started `started` children, of
which `live` still run, may start one more under the job ceilings `maxSpawns`
and `maxLive`. The host owns this check; the pin is the plugin's side of it,
and `proofs/tla/DynamicWorkflowsBudget.tla` restates it. -/
def admitSpawn (budget maxSpawns maxLive started live : Nat) : Bool :=
  decide (started < budget) && decide (started < maxSpawns) && decide (live < maxLive)

/-- A call without a script never reaches the host's answer. -/
theorem no_script_is_invalid (hostAnswer : HostAnswer) (spawns pinned step0 handlePresent : Bool) :
    stepOutcome false hostAnswer spawns pinned step0 handlePresent = .invalidNoScript := rfl

/-- The plugin traps only on a host failure of a call that has a script. -/
theorem trap_iff_host_failed (scriptPresent : Bool) (hostAnswer : HostAnswer)
    (spawns pinned step0 handlePresent : Bool) :
    stepOutcome scriptPresent hostAnswer spawns pinned step0 handlePresent = .trap ↔
      scriptPresent = true ∧
        (hostAnswer = .engineFailed ∨ hostAnswer = .badInput ∨ hostAnswer = .tooLarge) := by
  cases scriptPresent <;> cases hostAnswer <;> cases spawns <;> cases pinned <;> cases step0 <;>
    cases handlePresent <;> decide

/-- The plugin adds its pin only to a step-0 output that starts children
without a pin, and only under a handle that names the run. -/
theorem stamp_requires_named_unpinned_step0 (scriptPresent : Bool) (hostAnswer : HostAnswer)
    (spawns pinned step0 handlePresent : Bool)
    (stamped : stepOutcome scriptPresent hostAnswer spawns pinned step0 handlePresent = .stampPin) :
    scriptPresent = true ∧ hostAnswer = .output ∧ spawns = true ∧ pinned = false ∧
      step0 = true ∧ handlePresent = true := by
  revert stamped
  cases scriptPresent <;> cases hostAnswer <;> cases spawns <;> cases pinned <;> cases step0 <;>
    cases handlePresent <;> decide

/-- No step-0 output that starts children leaves the plugin without a pin:
one that passes through carries its own. -/
theorem step0_spawn_is_pinned (hostAnswer : HostAnswer) (pinned handlePresent : Bool)
    (passed : stepOutcome true hostAnswer true pinned true handlePresent = .passThrough) :
    pinned = true := by
  revert passed
  cases hostAnswer <;> cases pinned <;> cases handlePresent <;> decide

/-- A later step is never re-pinned and never fails for a missing handle, so
the budget a run pinned on step 0 stands. -/
theorem later_step_keeps_its_pin (scriptPresent : Bool) (hostAnswer : HostAnswer)
    (spawns pinned handlePresent : Bool) :
    stepOutcome scriptPresent hostAnswer spawns pinned false handlePresent ≠ .stampPin ∧
      stepOutcome scriptPresent hostAnswer spawns pinned false handlePresent ≠ .invalidNoHandle := by
  cases scriptPresent <;> cases hostAnswer <;> cases spawns <;> cases pinned <;>
    cases handlePresent <;> decide

/-- A missing handle fails the step only when the plugin would have pinned. -/
theorem no_handle_fails_only_a_pinning_step (scriptPresent : Bool) (hostAnswer : HostAnswer)
    (spawns pinned step0 handlePresent : Bool)
    (failed : stepOutcome scriptPresent hostAnswer spawns pinned step0 handlePresent
      = .invalidNoHandle) :
    needsPin spawns pinned step0 = true ∧ handlePresent = false := by
  revert failed
  cases scriptPresent <;> cases hostAnswer <;> cases spawns <;> cases pinned <;> cases step0 <;>
    cases handlePresent <;> decide

/-- The default budget is one the input schema admits. -/
theorem default_budget_in_schema_bounds :
    minAgentBudget ≤ defaultAgentBudget ∧ defaultAgentBudget ≤ maxAgentBudget := by decide

/-- A budget the schema admits is pinned as named, and the pinned budget of
any schema-valid call is within the schema's bounds. -/
theorem pinBudget_in_schema_bounds (named : Option Nat)
    (valid : ∀ n, named = some n → minAgentBudget ≤ n ∧ n ≤ maxAgentBudget) :
    minAgentBudget ≤ pinBudget named ∧ pinBudget named ≤ maxAgentBudget := by
  cases named with
  | none => exact default_budget_in_schema_bounds
  | some n => exact valid n rfl

theorem pinBudget_named (n : Nat) : pinBudget (some n) = n := rfl

/-- An admitted start keeps the run inside its pinned budget and both ceilings. -/
theorem admitSpawn_within (budget maxSpawns maxLive started live : Nat)
    (admitted : admitSpawn budget maxSpawns maxLive started live = true) :
    started + 1 ≤ budget ∧ started + 1 ≤ maxSpawns ∧ live + 1 ≤ maxLive := by
  simp [admitSpawn] at admitted
  omega

/-- A run that has spent its budget starts nothing more, whatever the ceilings. -/
theorem admitSpawn_refuses_spent (budget maxSpawns maxLive started live : Nat)
    (spent : budget ≤ started) : admitSpawn budget maxSpawns maxLive started live = false := by
  simp [admitSpawn]
  omega

end Packs.DynamicWorkflows
