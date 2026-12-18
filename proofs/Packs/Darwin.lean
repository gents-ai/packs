import Proofs.Conformance.Family

/-! The safety, mode, and multi-round state-machine decisions of the `darwin`
pack's plugin (`packs/experimental/darwin/plugins/darwin`): which command
classes each execution mode permits, when an accessibility element command
qualifies for the zero-latency safe text-field fast path, how risk scores from
`gents/decision` combine with deterministic hard-deny and confirmation floors,
and the exact multi-round `act` state machine. Each `conformance_function` is
replayed over its whole domain by the plugin's `cargo test` against the
production Rust that takes the decision. -/

namespace Packs.Darwin

/-! ## Execution modes -/

/-- Execution mode of a `darwin` action call. -/
inductive Mode where
  | dryRun
  | background
  | drive
  deriving DecidableEq, Repr, Lean.ToJson

/-- Structural class of a parsed command line. -/
inductive VerbClass where
  | elementAct
  | pointerAct
  | keyboardAct
  | openApp
  | wait
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a mode permits executing a command class. -/
inductive ModeVerdict where
  | allow
  | dryRunOnly
  | refuse
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a command class mutates the external desktop state. -/
def isMutating : VerbClass → Bool
  | .elementAct | .pointerAct | .keyboardAct | .openApp => true
  | .wait => false

/-- Whether `mode` permits `verbClass`. `driveAllowed` reflects the caller's
explicit `allow_drive: true` opt-in. -/
@[conformance_function]
def modeAllows (mode : Mode) (verbClass : VerbClass) (driveAllowed : Bool) : ModeVerdict :=
  match mode, verbClass with
  | .dryRun, _ => .dryRunOnly
  | .background, .wait | .background, .elementAct | .background, .openApp => .allow
  | .background, .pointerAct | .background, .keyboardAct => .refuse
  | .drive, .wait => .allow
  | .drive, _ => if driveAllowed then .allow else .refuse

/-- Dry-run never permits injecting any mutating command. -/
theorem dry_run_never_mutates (verbClass : VerbClass) (driveAllowed : Bool)
    (hmut : isMutating verbClass = true) :
    modeAllows .dryRun verbClass driveAllowed = .dryRunOnly := by
  revert hmut
  cases verbClass <;> cases driveAllowed <;> decide

/-- Background mode never permits raw pointer or keyboard injection. -/
theorem background_never_drives_pointer_or_keyboard (driveAllowed : Bool) :
    modeAllows .background .pointerAct driveAllowed = .refuse ∧
    modeAllows .background .keyboardAct driveAllowed = .refuse := by
  cases driveAllowed <;> exact ⟨rfl, rfl⟩

/-- Drive mode refuses all mutating commands unless `allow_drive` is explicitly set. -/
theorem drive_requires_opt_in (verbClass : VerbClass) (hmut : isMutating verbClass = true) :
    modeAllows .drive verbClass false = .refuse := by
  revert hmut
  cases verbClass <;> decide

/-! ## Fast path -/

/-- Non-destructive interaction class used by `fastPathEligible` to decide
whether a command may skip the `gents/decision` round-trip.
- `other`: buttons, raw clicks, drags, key combos, app launches, or text entry
  in non-search/URL/terminal fields — always consults `gents/decision`.
- `safeTextField`: single-line plain-text typing into a benign non-URL/terminal
  search/filter field outside a dialog.
- `elementNav`: non-mutating accessibility navigation (`focus #N`, `select #N`,
  or `press #N` on a benign tab, sidebar row, tree item, or disclosure triangle
  outside a dialog).
- `pointerNav`: non-clicking pointer movement or viewport scrolling (`move`,
  `scroll`). -/
inductive FastPathKind where
  | other
  | safeTextField
  | elementNav
  | pointerNav
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a command qualifies for the zero-latency fast path (skipping the
`gents/decision` risk check). Browser address/URL bars, terminal/command inputs,
typed URL schemes (`isNavigationOrUrl`), dialogs, password targets, multiline
text, risky element names, and all `.other` targets (buttons, links, raw clicks,
drags, shortcuts, app launches) always go through the decision model. -/
@[conformance_function]
def fastPathEligible
    (verbClass : VerbClass)
    (kind : FastPathKind)
    (inDialog : Bool)
    (isPassword : Bool)
    (isNavigationOrUrl : Bool)
    (hasNewlineOrCtrl : Bool)
    (nameSafe : Bool)
    (floorRisky : Bool) : Bool :=
  match verbClass, kind with
  | .elementAct, .safeTextField | .elementAct, .elementNav =>
      !inDialog && !isPassword && !isNavigationOrUrl
        && !hasNewlineOrCtrl && nameSafe && !floorRisky
  | .pointerAct, .pointerNav =>
      !inDialog && !isPassword && !floorRisky
  | _, _ => false

/-- Keyboard, app-open, and wait commands never take the fast path. -/
theorem keyboard_open_wait_never_fast_path
    (verbClass : VerbClass)
    (h : verbClass = .keyboardAct ∨ verbClass = .openApp ∨ verbClass = .wait)
    (kind : FastPathKind)
    (inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky : Bool) :
    fastPathEligible verbClass kind inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky = false := by
  rcases h with rfl | rfl | rfl <;> cases kind <;> rfl

/-- General `.other` commands (buttons, links, raw clicks, drags) never take the fast path. -/
theorem other_kind_never_fast_path
    (verbClass : VerbClass)
    (inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky : Bool) :
    fastPathEligible verbClass .other inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky = false := by
  cases verbClass <;> rfl

/-- Password fields, dialogs, and risky element names never take the fast path. -/
theorem unsafe_targets_never_fast_path
    (verbClass : VerbClass)
    (kind : FastPathKind)
    (inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky : Bool)
    (h : inDialog = true ∨ isPassword = true ∨ floorRisky = true) :
    fastPathEligible verbClass kind inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky = false := by
  revert h
  cases verbClass <;> cases kind <;> cases inDialog <;> cases isPassword <;>
    cases isNavigationOrUrl <;> cases hasNewlineOrCtrl <;>
    cases nameSafe <;> cases floorRisky <;> decide

/-- Element commands targeting URL/command inputs, multiline/control text, or
unsafe names never take the fast path. -/
theorem unsafe_element_inputs_never_fast_path
    (kind : FastPathKind)
    (inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky : Bool)
    (h : isNavigationOrUrl = true ∨ hasNewlineOrCtrl = true ∨ nameSafe = false) :
    fastPathEligible .elementAct kind inDialog isPassword isNavigationOrUrl hasNewlineOrCtrl nameSafe floorRisky = false := by
  revert h
  cases kind <;> cases inDialog <;> cases isPassword <;>
    cases isNavigationOrUrl <;> cases hasNewlineOrCtrl <;>
    cases nameSafe <;> cases floorRisky <;> decide

/-! ## Risk scoring from `gents/decision` -/

/-- Coarse bucket of the `risk` score (0..4) returned by `gents/decision`. -/
inductive RiskBucket where
  | low
  | medium
  | high
  | invalid
  deriving DecidableEq, Repr, Lean.ToJson

/-- Outcome of consulting `gents/decision` for a mutating command. -/
inductive DecisionOutcome where
  | notNeeded
  | lowRisk
  | highRisk
  | malformed
  | unavailable
  deriving DecidableEq, Repr, Lean.ToJson

/-- Classifies a `gents/decision` risk response (`score` 0..4 and `irreversible`
probability >= 0.5). Invalid/out-of-range answers fail closed as `malformed`. -/
@[conformance_function]
def riskScoreClass (bucket : RiskBucket) (irreversible : Bool) : DecisionOutcome :=
  match bucket with
  | .invalid => .malformed
  | .high => .highRisk
  | .low | .medium => if irreversible then .highRisk else .lowRisk

/-- An invalid score always fails closed as `malformed`. -/
theorem invalid_score_is_malformed (irreversible : Bool) :
    riskScoreClass .invalid irreversible = .malformed := by
  cases irreversible <;> rfl

/-- High risk or an irreversible judgment always maps to `highRisk`. -/
theorem high_or_irreversible_is_high_risk :
    riskScoreClass .high false = .highRisk ∧
    riskScoreClass .high true = .highRisk ∧
    riskScoreClass .low true = .highRisk ∧
    riskScoreClass .medium true = .highRisk := ⟨rfl, rfl, rfl, rfl⟩

/-! ## Safety gate -/

/-- Final gate verdict for one command line. -/
inductive SafetyVerdict where
  | deny
  | confirm
  | allow
  deriving DecidableEq, Repr, Lean.ToJson

/-- Combines deterministic rules, the authoritative AX-name risk floor,
fast-path clearance, and `gents/decision` outcome into one verdict. -/
@[conformance_function]
def safetyVerdict
    (hardDeny : Bool)
    (alwaysConfirm : Bool)
    (isPasswordTarget : Bool)
    (floorRisky : Bool)
    (backsOut : Bool)
    (fastPath : Bool)
    (decision : DecisionOutcome)
    (confirmed : Bool) : SafetyVerdict :=
  if hardDeny then
    .deny
  else if alwaysConfirm || isPasswordTarget || (floorRisky && !backsOut) then
    if confirmed then .allow else .confirm
  else if fastPath then
    .allow
  else
    match decision with
    | .notNeeded | .lowRisk => .allow
    | .highRisk | .malformed | .unavailable =>
        if confirmed then .allow else .confirm

/-- Hard-denied commands are never allowed, even when `confirmed` is true. -/
theorem hard_deny_cannot_be_confirmed
    (alwaysConfirm isPasswordTarget floorRisky backsOut fastPath confirmed : Bool)
    (decision : DecisionOutcome) :
    safetyVerdict true alwaysConfirm isPasswordTarget floorRisky backsOut fastPath decision confirmed = .deny := by
  rfl

/-- Malformed or unavailable decision responses fail closed on unconfirmed
non-fast-path commands. -/
theorem decision_failure_fails_closed
    (alwaysConfirm isPasswordTarget floorRisky backsOut : Bool) :
    safetyVerdict false alwaysConfirm isPasswordTarget floorRisky backsOut false .malformed false = .confirm ∧
    safetyVerdict false alwaysConfirm isPasswordTarget floorRisky backsOut false .unavailable false = .confirm := by
  cases alwaysConfirm <;> cases isPasswordTarget <;> cases floorRisky <;> cases backsOut <;>
    exact ⟨rfl, rfl⟩

/-- A risky element name that does not back out requires confirmation even when
the decision model reports low risk. -/
theorem risky_floor_overrides_low_risk
    (alwaysConfirm isPasswordTarget fastPath : Bool) :
    safetyVerdict false alwaysConfirm isPasswordTarget true false fastPath .lowRisk false = .confirm := by
  cases alwaysConfirm <;> cases isPasswordTarget <;> cases fastPath <;> decide

/-! ## Multi-round `act` state machine -/

/-- Phase of a multi-round `act` / `instant` plugin invocation. -/
inductive ActPhase where
  | start
  | inspected
  | decided
  | executed
  deriving DecidableEq, Repr, Lean.ToJson

/-- Next transition chosen by `actStep` in production `run_act_or_instant`. -/
inductive ActStep where
  | unavailable
  | modeRefuse
  | deny
  | inspectWorker
  | callDecision
  | dryRunPlan
  | needsConfirm
  | dispatchWorker
  | finishOk
  | finishAborted
  deriving DecidableEq, Repr, Lean.ToJson

/-- Pure state-machine transition for `op=act` / `op=instant`.
- `hasWorker`: native Swift worker service is attached.
- `needsInspect`: batch references `#N` accessibility elements requiring
  authoritative metadata from the worker.
- `anyModeRefuse`: at least one line is refused by `modeAllows`.
- `anyHardDeny`: at least one line (or the batch) is hard-denied.
- `anyNeedsDecision`: at least one non-confirmed mutating line needs `gents/decision`.
- `decisionAvailable`: host granted `tool_calls`.
- `anyConfirm`: at least one line settled to `.confirm`.
- `workerAborted`: worker `/act` response reported `aborted == true`. -/
@[conformance_function]
def actStep
    (mode : Mode)
    (phase : ActPhase)
    (hasWorker : Bool)
    (needsInspect : Bool)
    (anyModeRefuse : Bool)
    (anyHardDeny : Bool)
    (anyNeedsDecision : Bool)
    (decisionAvailable : Bool)
    (anyConfirm : Bool)
    (workerAborted : Bool) : ActStep :=
  match phase with
  | .executed =>
      if workerAborted then .finishAborted else .finishOk
  | .start =>
      if anyModeRefuse then .modeRefuse
      else if anyHardDeny then .deny
      else if needsInspect then
        if hasWorker then .inspectWorker else .unavailable
      else if anyNeedsDecision && decisionAvailable then .callDecision
      else if mode == .dryRun then .dryRunPlan
      else if anyConfirm then .needsConfirm
      else if hasWorker then .dispatchWorker
      else .unavailable
  | .inspected =>
      if anyModeRefuse then .modeRefuse
      else if anyHardDeny then .deny
      else if anyNeedsDecision && decisionAvailable then .callDecision
      else if mode == .dryRun then .dryRunPlan
      else if anyConfirm then .needsConfirm
      else if hasWorker then .dispatchWorker
      else .unavailable
  | .decided =>
      if anyModeRefuse then .modeRefuse
      else if anyHardDeny then .deny
      else if mode == .dryRun then .dryRunPlan
      else if anyConfirm then .needsConfirm
      else if hasWorker then .dispatchWorker
      else .unavailable

/-- Hard-denied batches never call `gents/decision` and never dispatch to the worker. -/
theorem hard_deny_never_calls_decision_or_worker
    (mode : Mode) (phase : ActPhase)
    (hasWorker needsInspect anyNeedsDecision decisionAvailable anyConfirm workerAborted : Bool)
    (notExec : phase ≠ .executed) :
    actStep mode phase hasWorker needsInspect false true anyNeedsDecision decisionAvailable anyConfirm workerAborted = .deny := by
  cases phase
  · rfl
  · rfl
  · rfl
  · exact absurd rfl notExec

/-- Dry-run never dispatches to the worker. -/
theorem dry_run_never_dispatches
    (phase : ActPhase)
    (hasWorker needsInspect anyModeRefuse anyHardDeny anyNeedsDecision decisionAvailable anyConfirm workerAborted : Bool) :
    actStep .dryRun phase hasWorker needsInspect anyModeRefuse anyHardDeny anyNeedsDecision decisionAvailable anyConfirm workerAborted ≠ .dispatchWorker := by
  cases phase <;> cases hasWorker <;> cases needsInspect <;>
    cases anyModeRefuse <;> cases anyHardDeny <;> cases anyNeedsDecision <;>
    cases decisionAvailable <;> cases anyConfirm <;> cases workerAborted <;> decide

/-- Unconfirmed actions never dispatch to the worker. -/
theorem unconfirmed_never_dispatches
    (mode : Mode) (phase : ActPhase)
    (hasWorker needsInspect anyModeRefuse anyHardDeny anyNeedsDecision decisionAvailable workerAborted : Bool) :
    actStep mode phase hasWorker needsInspect anyModeRefuse anyHardDeny anyNeedsDecision decisionAvailable true workerAborted ≠ .dispatchWorker := by
  cases mode <;> cases phase <;> cases hasWorker <;> cases needsInspect <;>
    cases anyModeRefuse <;> cases anyHardDeny <;> cases anyNeedsDecision <;>
    cases decisionAvailable <;> cases workerAborted <;> decide

/-- An aborted worker execution never finishes as ok. -/
theorem aborted_worker_never_finishes_ok
    (mode : Mode)
    (hasWorker needsInspect anyModeRefuse anyHardDeny anyNeedsDecision decisionAvailable anyConfirm : Bool) :
    actStep mode .executed hasWorker needsInspect anyModeRefuse anyHardDeny anyNeedsDecision decisionAvailable anyConfirm true = .finishAborted := rfl

end Packs.Darwin
