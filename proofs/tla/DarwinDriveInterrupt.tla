---- MODULE DarwinDriveInterrupt ----
\* lean: none
\* crates: none
\* models: Packs.Darwin.modeAllows, Packs.Darwin.actStep
\* paths: packs/experimental/darwin

\* Concurrent interleaving of a drive-mode `/act` batch in the macOS worker,
\* its listen-only `HumanInputTap`, synthetic input holds (`hold_mouse`/
\* `hold_key`), post-action settle/observe, optional focus restoration, and
\* concurrent operator input.
\*
\* Safeguards, each removed by one constant:
\*   TapRequired             drive execution fails closed when `HumanInputTap`
\*                           cannot start.
\*   ReleaseHoldsOnAbort     aborting a batch or detecting operator input
\*                           (including during post-action observation/restore)
\*                           releases all outstanding synthetic holds before
\*                           returning.
\*   SkipRestoreOnInterrupt  `HumanInputTap` stays active through focus
\*                           restoration and skips restoring whenever operator
\*                           input arrived (removing this stops the tap early
\*                           before restoring, exposing the race).

EXTENDS Naturals

CONSTANTS
  TapRequired,
  ReleaseHoldsOnAbort,
  SkipRestoreOnInterrupt

VARIABLES
  tapAvailable,       \* whether CGEvent.tapCreate succeeds on this host
  tapActive,          \* whether HumanInputTap is currently running
  phase,              \* "init", "running", "holding", "observing", "restoring", "done", "aborted"
  humanTouched,       \* TRUE once the operator touches mouse/keyboard
  interruptLatched,   \* TRUE once HumanInputTap detects operator input
  heldCount,          \* number of outstanding synthetic holds (0..1)
  droveUnmonitored,   \* TRUE if synthetic input ran without an active tap
  focusStolen         \* TRUE if restorePreviousFocus ran after humanTouched
vars == <<tapAvailable, tapActive, phase, humanTouched, interruptLatched,
          heldCount, droveUnmonitored, focusStolen>>

Init ==
  /\ tapAvailable \in {FALSE, TRUE}
  /\ tapActive = FALSE
  /\ phase = "init"
  /\ humanTouched = FALSE
  /\ interruptLatched = FALSE
  /\ heldCount = 0
  /\ droveUnmonitored = FALSE
  /\ focusStolen = FALSE

StartBatch ==
  /\ phase = "init"
  /\ IF tapAvailable THEN
       /\ tapActive' = TRUE
       /\ phase' = "running"
     ELSE IF TapRequired THEN
       /\ tapActive' = FALSE
       /\ phase' = "aborted"
     ELSE
       /\ tapActive' = FALSE
       /\ phase' = "running"
  /\ UNCHANGED <<tapAvailable, humanTouched, interruptLatched, heldCount,
                 droveUnmonitored, focusStolen>>

HumanInput ==
  /\ phase \in {"running", "holding", "observing", "restoring"}
  /\ ~humanTouched
  /\ humanTouched' = TRUE
  /\ interruptLatched' = (interruptLatched \/ tapActive)
  /\ UNCHANGED <<tapAvailable, tapActive, phase, heldCount,
                 droveUnmonitored, focusStolen>>

PostHold ==
  /\ phase = "running"
  /\ IF interruptLatched THEN
       /\ phase' = "aborted"
       /\ tapActive' = FALSE
       /\ UNCHANGED <<heldCount, droveUnmonitored>>
     ELSE
       /\ phase' = "holding"
       /\ heldCount' = 1
       /\ droveUnmonitored' = (droveUnmonitored \/ ~tapActive)
       /\ UNCHANGED <<tapActive>>
  /\ UNCHANGED <<tapAvailable, humanTouched, interruptLatched, focusStolen>>

\* Explicit release in the same batch: clears heldCount before observation.
ExplicitRelease ==
  /\ phase = "holding"
  /\ ~interruptLatched
  /\ phase' = "observing"
  /\ heldCount' = 0
  /\ UNCHANGED <<tapAvailable, tapActive, humanTouched, interruptLatched,
                 droveUnmonitored, focusStolen>>

\* Batch ends with an intentional hold still open (cross-batch hold) or aborts.
KeepHoldOrAbort ==
  /\ phase = "holding"
  /\ IF interruptLatched THEN
       /\ phase' = "aborted"
       /\ tapActive' = FALSE
       /\ heldCount' = IF ReleaseHoldsOnAbort THEN 0 ELSE heldCount
     ELSE
       /\ phase' = "observing"
       /\ UNCHANGED <<tapActive, heldCount>>
  /\ UNCHANGED <<tapAvailable, humanTouched, interruptLatched,
                 droveUnmonitored, focusStolen>>

\* Transition from observation to focus restoration. With SkipRestoreOnInterrupt
\* TRUE, the tap stays active through restoration; when FALSE, the tap is
\* stopped before restoring, opening the race with HumanInput.
BeginRestore ==
  /\ phase = "observing"
  /\ phase' = "restoring"
  /\ tapActive' = IF SkipRestoreOnInterrupt THEN tapActive ELSE FALSE
  /\ UNCHANGED <<tapAvailable, humanTouched, interruptLatched, heldCount,
                 droveUnmonitored, focusStolen>>

RestoreAndFinish ==
  /\ phase = "restoring"
  /\ tapActive' = FALSE
  /\ phase' = "done"
  /\ focusStolen' =
       IF SkipRestoreOnInterrupt /\ interruptLatched THEN
         focusStolen
       ELSE
         (focusStolen \/ humanTouched)
  /\ heldCount' =
       IF interruptLatched /\ ReleaseHoldsOnAbort THEN
         0
       ELSE
         heldCount
  /\ UNCHANGED <<tapAvailable, humanTouched, interruptLatched, droveUnmonitored>>

Next ==
  StartBatch \/ HumanInput \/ PostHold \/ ExplicitRelease \/ KeepHoldOrAbort
    \/ BeginRestore \/ RestoreAndFinish

Spec == Init /\ [][Next]_vars

NoUnmonitoredDrive == ~droveUnmonitored
NoStuckHoldOnReturn ==
  ((phase = "aborted") \/ (phase = "done" /\ humanTouched)) => heldCount = 0
NeverStealsFocusFromHuman == ~focusStolen
====
