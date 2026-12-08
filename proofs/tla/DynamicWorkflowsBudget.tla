---- MODULE DynamicWorkflowsBudget ----
\* lean: none
\* crates: none
\* models: Packs.DynamicWorkflows.pinBudget, Packs.DynamicWorkflows.needsPin, Packs.DynamicWorkflows.admitSpawn
\* paths: packs/core/dynamic_workflows

\* One run of the `workflow` tool of packs/core/dynamic_workflows. The run's
\* script is stepped again and again; its children start and finish in any
\* order between steps. Step 0 pins the run: `PinBudget` restates
\* `Packs.DynamicWorkflows.pinBudget`, the agent budget the plugin stamps (the
\* call's, or the default). `NeedsPin` restates `Packs.DynamicWorkflows.needsPin`
\* for a step that starts children and carries no pin of its own: the plugin
\* stamps it only on step 0. `AdmitSpawn` restates
\* `Packs.DynamicWorkflows.admitSpawn`, the check a child start passes: the
\* budget the pin names and the job ceilings of the caller's configuration
\* (`max_spawns`, `max_live` in pack_config.json).
\*
\* The spec assumes a second stamp would replace the pin and start its count
\* of spent starts again; that is what `PinOnce` keeps from happening.
\*
\* Safeguards, each removed by one constant:
\*   Admit    a child starts only when `AdmitSpawn` holds; without it a step
\*            starts as many children as it asks for.
\*   PinOnce  the plugin stamps its pin only on step 0; without it every later
\*            step that starts children is stamped again.

EXTENDS Naturals

CONSTANTS HasNamed, Named, MaxSpawns, MaxLive, StartLimit, Admit, PinOnce

VARIABLES pinned, budget, spent, started, live
vars == <<pinned, budget, spent, started, live>>

DefaultAgentBudget == 8

PinBudget == IF HasNamed THEN Named ELSE DefaultAgentBudget

\* The step starts children and its output carries no pin.
NeedsPin(step0) == step0

AdmitSpawn(b, s, l) == s < b /\ s < MaxSpawns /\ l < MaxLive

Init ==
  /\ pinned = FALSE
  /\ budget = 0
  /\ spent = 0
  /\ started = 0
  /\ live = 0

\* Step 0 starts children: the plugin stamps the run's pin.
Pin ==
  /\ ~pinned
  /\ NeedsPin(TRUE)
  /\ pinned' = TRUE
  /\ budget' = PinBudget
  /\ UNCHANGED <<spent, started, live>>

\* A later step starts children. With PinOnce it keeps the run's pin.
Restamp ==
  /\ pinned
  /\ PinOnce => NeedsPin(FALSE)
  /\ spent' = 0
  /\ UNCHANGED <<pinned, budget, started, live>>

Start ==
  /\ pinned
  /\ started < StartLimit
  /\ Admit => AdmitSpawn(budget, spent, live)
  /\ spent' = spent + 1
  /\ started' = started + 1
  /\ live' = live + 1
  /\ UNCHANGED <<pinned, budget>>

Finish ==
  /\ live > 0
  /\ live' = live - 1
  /\ UNCHANGED <<pinned, budget, spent, started>>

Next == Pin \/ Restamp \/ Start \/ Finish

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ pinned \in BOOLEAN
  /\ budget \in {0, PinBudget}
  /\ spent \in 0..StartLimit
  /\ started \in 0..StartLimit
  /\ live \in 0..StartLimit

\* A run starts no more children than the budget its pin names.
WithinBudget == started <= PinBudget

\* A run stays inside the job ceilings of the caller's configuration.
WithinCeilings == started <= MaxSpawns /\ live <= MaxLive

\* Nothing starts before the run is pinned.
PinnedBeforeStart == started > 0 => pinned
====
