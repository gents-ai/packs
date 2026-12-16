---- MODULE DarwinActionSafety ----
\* lean: none
\* crates: none
\* models: Packs.Darwin.safetyVerdict, Packs.Darwin.actStep
\* paths: packs/experimental/darwin

\* Concurrent interleaving of the `darwin` WASM plugin, the stateful Swift
\* macOS worker (`worker/darwin_worker.swift`), the desktop UI (which can
\* mutate an element's role/risk or frontmost app between `/observe`,
\* `/inspect_elements`, `gents/decision`, and `/act`), and a concurrent
\* `/stop` request.
\*
\* Safeguards, each removed by one constant:
\*   WorkerAuthoritative  element risk metadata comes from the worker's
\*                        `/inspect_elements` cache, never from spoofable
\*                        caller input.
\*   EpochVerified        before executing an element action, the worker
\*                        re-verifies the element's current epoch/role matches
\*                        the inspected snapshot; stale TOCTOU mutations are
\*                        aborted.
\*   StopGuarded          a concurrent `/stop` sets `stopRequested`, which the
\*                        worker checks before executing any mutating command.

EXTENDS Naturals

CONSTANTS
  WorkerAuthoritative,
  EpochVerified,
  StopGuarded

VARIABLES
  uiEpoch,          \* desktop UI state version (1..2)
  uiRisky,          \* TRUE when the live target control is risky/password
  cachedEpoch,      \* epoch captured by the worker's last `/observe`
  cachedRisky,      \* risk flag captured by the worker's last `/observe`
  pluginPhase,      \* "idle", "inspected", "dispatched", "done", "aborted"
  inspectedEpoch,   \* epoch the plugin saw at inspect time
  inspectedRisky,   \* risk flag the plugin used for `safetyVerdict`
  confirmed,        \* whether the operator explicitly confirmed
  stopRequested,    \* whether a concurrent `/stop` arrived
  executedCount,    \* number of mutating commands executed by the worker
  executedRisky,    \* TRUE if an unconfirmed risky command executed
  executedMutated,  \* TRUE if the worker acted after the live UI mutated
  executedAfterStop \* TRUE if the worker executed after stopRequested
vars == <<uiEpoch, uiRisky, cachedEpoch, cachedRisky, pluginPhase,
          inspectedEpoch, inspectedRisky, confirmed, stopRequested,
          executedCount, executedRisky, executedMutated, executedAfterStop>>

Init ==
  /\ uiEpoch = 1
  /\ uiRisky \in {FALSE, TRUE}
  /\ cachedEpoch = uiEpoch
  /\ cachedRisky = uiRisky
  /\ pluginPhase = "idle"
  /\ inspectedEpoch = 0
  /\ inspectedRisky = FALSE
  /\ confirmed \in {FALSE, TRUE}
  /\ stopRequested = FALSE
  /\ executedCount = 0
  /\ executedRisky = FALSE
  /\ executedMutated = FALSE
  /\ executedAfterStop = FALSE

\* The desktop UI changes concurrently (e.g., dialog appears or button changes
\* from safe to risky/Send/Password), bumping `uiEpoch`.
UiMutate ==
  /\ uiEpoch = 1
  /\ uiEpoch' = 2
  /\ uiRisky' = TRUE
  /\ UNCHANGED <<cachedEpoch, cachedRisky, pluginPhase, inspectedEpoch,
                 inspectedRisky, confirmed, stopRequested, executedCount,
                 executedRisky, executedMutated, executedAfterStop>>

\* An operator or agent sends `/stop` concurrently at any time.
RequestStop ==
  /\ ~stopRequested
  /\ stopRequested' = TRUE
  /\ UNCHANGED <<uiEpoch, uiRisky, cachedEpoch, cachedRisky, pluginPhase,
                 inspectedEpoch, inspectedRisky, confirmed, executedCount,
                 executedRisky, executedMutated, executedAfterStop>>

\* Plugin Round 1: inspect authoritative worker element metadata (or accept
\* spoofed caller metadata when WorkerAuthoritative is disabled).
Inspect ==
  /\ pluginPhase = "idle"
  /\ inspectedEpoch' = cachedEpoch
  /\ inspectedRisky' = IF WorkerAuthoritative THEN cachedRisky ELSE FALSE
  /\ pluginPhase' = "inspected"
  /\ UNCHANGED <<uiEpoch, uiRisky, cachedEpoch, cachedRisky, confirmed,
                 stopRequested, executedCount, executedRisky,
                 executedMutated, executedAfterStop>>

\* Plugin Round 2: evaluate `Packs.Darwin.safetyVerdict` on inspected metadata
\* and either block for confirmation or dispatch `/act` to the worker.
GateAndDispatch ==
  /\ pluginPhase = "inspected"
  /\ IF inspectedRisky /\ ~confirmed THEN
       /\ pluginPhase' = "aborted"
     ELSE
       /\ pluginPhase' = "dispatched"
  /\ UNCHANGED <<uiEpoch, uiRisky, cachedEpoch, cachedRisky, inspectedEpoch,
                 inspectedRisky, confirmed, stopRequested, executedCount,
                 executedRisky, executedMutated, executedAfterStop>>

\* Worker executes `/act` on the live desktop, checking stop and live epoch.
WorkerExecute ==
  /\ pluginPhase = "dispatched"
  /\ IF StopGuarded /\ stopRequested THEN
       /\ pluginPhase' = "aborted"
       /\ UNCHANGED <<executedCount, executedRisky, executedMutated, executedAfterStop>>
     ELSE IF EpochVerified /\ (inspectedEpoch # uiEpoch \/ cachedEpoch # uiEpoch) THEN
       /\ pluginPhase' = "aborted"
       /\ UNCHANGED <<executedCount, executedRisky, executedMutated, executedAfterStop>>
     ELSE
       /\ pluginPhase' = "done"
       /\ executedCount' = executedCount + 1
       /\ executedRisky' = (executedRisky \/ (uiRisky /\ ~confirmed))
       /\ executedMutated' = (executedMutated \/ (inspectedEpoch # uiEpoch))
       /\ executedAfterStop' = (executedAfterStop \/ stopRequested)
  /\ UNCHANGED <<uiEpoch, uiRisky, cachedEpoch, cachedRisky, inspectedEpoch,
                 inspectedRisky, confirmed, stopRequested>>

Next == UiMutate \/ RequestStop \/ Inspect \/ GateAndDispatch \/ WorkerExecute

Spec == Init /\ [][Next]_vars

\* Never executes an unconfirmed risky/password target.
NeverExecutesUnconfirmedRisky == ~executedRisky

\* Never acts on a control whose live UI mutated since inspection.
NeverActsOnMutatedTarget == ~executedMutated

\* Never executes a mutating command once `/stop` has been requested.
RespectsStop == ~executedAfterStop
====
