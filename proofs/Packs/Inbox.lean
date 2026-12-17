import Proofs.Conformance.Family

/-! The `gents/inbox` pack (`packs/core/inbox`): which notice the `inbox`
tool's `file` verb updates or creates (`plugins/inbox/source/inbox.rs`), what
the `inbox_actor` does to a notice for each action a person takes
(`plugins/inbox_actor/source/actions.rs`), and which notices it expires
(`expiry.rs`) and which notices and actions it deletes (`prune.rs`).

The node runs the queries the plugins ask for; the model runs them too, over
the notices listed newest first, as the `open` query orders them, and reads
the highest stored `number` as the `highest` query does. Times are
whole seconds since the Unix epoch: both plugins write a time as
`YYYY-MM-DDTHH:MM:SSZ`, the second it falls in, and the node compares those
times, whose order is the order of the seconds they name. -/

namespace Packs.Inbox

open Lean (ToJson)
open Conformance

/-- A notice's `status`. -/
inductive NoticeStatus where
  | «open»
  | acknowledged
  | dismissed
  | expired
  deriving DecidableEq, Repr, ToJson

def NoticeStatus.isOpen : NoticeStatus → Bool
  | .«open» => true
  | _ => false

/-- Dismissed and expired notices are closed; nothing moves them again. -/
def NoticeStatus.closed : NoticeStatus → Bool
  | .dismissed => true
  | .expired => true
  | _ => false

theorem NoticeStatus.isOpen_iff (status : NoticeStatus) :
    status.isOpen = true ↔ status = .«open» := by
  cases status <;> decide

theorem NoticeStatus.closed_iff (status : NoticeStatus) :
    status.closed = true ↔ status = .dismissed ∨ status = .expired := by
  cases status <;> decide

/-- A `NoticeAction`'s `status`. -/
inductive ActionStatus where
  | pending
  | applied
  | refused
  deriving DecidableEq, Repr, ToJson

/-- Applied and refused actions are settled. -/
def ActionStatus.settled : ActionStatus → Bool
  | .applied => true
  | .refused => true
  | .pending => false

/-! ## The `file` verb of the `inbox` tool -/

namespace Tool

/-- A notice as a filing's queries read it. `number` is the stored integer
field the tool writes beside `notice_id`, which is `<key>#<number>`: the tool
refuses a key holding `#`. -/
structure Notice where
  key : String
  number : Nat
  agent : String
  status : NoticeStatus
  deriving DecidableEq, Repr, ToJson

/-- The filing's `open` query: the newest notice under `key` that is open and
was filed by the calling Agent (`agent_did` is `$caller.did`), limit 1. -/
def ownOpen (store : List Notice) (caller key : String) : Option Notice :=
  store.find? fun notice => notice.key == key && notice.status == .«open» && notice.agent == caller

/-- The notices under `key`, whoever filed them and whatever their status. -/
def underKey (store : List Notice) (key : String) : List Notice :=
  store.filter fun notice => notice.key == key

/-- The highest of some numbers, `0` for none. -/
def highest : List Nat → Nat
  | [] => 0
  | number :: rest => max number (highest rest)

/-- The number of the notice a filing creates: one above the key's highest
stored number. The filing's `highest` query reads it: `number` at least 1
under the key, ordered by `number` descending, limit 1. A number below 1
cannot raise the highest above 0, so leaving those out changes nothing. -/
def nextNumber (store : List Notice) (key : String) : Nat :=
  highest ((underKey store key).map (·.number)) + 1

inductive Filed where
  | created
  | updated
  deriving DecidableEq, Repr, ToJson

/-- What `file` answers: `filed`, and the number of its `notice_id`. -/
structure Outcome where
  filed : Filed
  number : Nat
  deriving DecidableEq, Repr, ToJson

/-- `file` once the node has answered both queries: the calling Agent's own
open notice under the key is updated; without one, `<key>#<nextNumber>` is
inserted (`on_conflict: fail`). -/
def file (store : List Notice) (caller key : String) : Outcome :=
  match ownOpen store caller key with
  | some notice => ⟨.updated, notice.number⟩
  | none => ⟨.created, nextNumber store key⟩

/-- The notice `ownOpen` finds is in the store, under the key, open, and the
calling Agent's. -/
theorem ownOpen_is_own {store : List Notice} {caller key : String} {notice : Notice}
    (found : ownOpen store caller key = some notice) :
    notice ∈ store ∧ notice.key = key ∧ notice.status = .«open» ∧ notice.agent = caller := by
  unfold ownOpen at found
  have holds := List.find?_some found
  simp only [Bool.and_eq_true, beq_iff_eq] at holds
  exact ⟨List.mem_of_find?_eq_some found, holds.1.1, holds.1.2, holds.2⟩

/-- A filing that updates updates the calling Agent's own open notice under
the key. -/
theorem file_updates_own_open (store : List Notice) (caller key : String)
    (updated : (file store caller key).filed = .updated) :
    ∃ notice ∈ store, notice.key = key ∧ notice.status = .«open» ∧ notice.agent = caller ∧
      (file store caller key).number = notice.number := by
  cases found : ownOpen store caller key with
  | none => simp [file, found] at updated
  | some notice =>
    have own := ownOpen_is_own found
    refine ⟨notice, own.1, own.2.1, own.2.2.1, own.2.2.2, ?_⟩
    simp [file, found]

/-- A filing never updates another Agent's notice. -/
theorem another_agents_notice_is_never_updated (store : List Notice) (caller key : String)
    (notice : Notice) (theirs : notice.agent ≠ caller) :
    ownOpen store caller key ≠ some notice := by
  intro found
  exact theirs (ownOpen_is_own found).2.2.2

/-- In one state of the store, two Agents filing under one key never update
the same notice, so neither overwrites the other. Two filings racing are not
covered: two Agents with no open notice of their own under the key, filing at
the same moment, both create the same number, and the unique `notice_id`
refuses the second insert; filing again then succeeds. -/
theorem two_agents_never_update_one_notice {store : List Notice} {first second key : String}
    {mine theirs : Notice} (differ : first ≠ second)
    (firstFinds : ownOpen store first key = some mine)
    (secondFinds : ownOpen store second key = some theirs) :
    mine ≠ theirs := by
  intro same
  have firstOwns := (ownOpen_is_own firstFinds).2.2.2
  have secondOwns := (ownOpen_is_own secondFinds).2.2.2
  subst same
  exact differ (firstOwns.symm.trans secondOwns)

/-- A filing never updates a notice that is not open: a dismissed or expired
notice is never reopened, nor an acknowledged one refiled. -/
theorem filing_never_reopens (store : List Notice) (caller key : String) (notice : Notice)
    (notOpen : notice.status ≠ .«open») :
    ownOpen store caller key ≠ some notice := by
  intro found
  exact notOpen (ownOpen_is_own found).2.2.1

/-- Without an open notice of its own under the key, an Agent's filing
creates one. -/
theorem file_creates_without_own_open (store : List Notice) (caller key : String)
    (noneOpen : ∀ notice ∈ store, notice.key = key → notice.agent = caller →
      notice.status ≠ .«open») :
    (file store caller key).filed = .created := by
  have nothing : ownOpen store caller key = none := by
    unfold ownOpen
    rw [List.find?_eq_none]
    intro notice mem holds
    simp only [Bool.and_eq_true, beq_iff_eq] at holds
    exact noneOpen notice mem holds.1.1 holds.2 holds.1.2
  simp [file, nothing]

theorem le_highest (numbers : List Nat) : ∀ number, number ∈ numbers → number ≤ highest numbers := by
  induction numbers with
  | nil => intro number mem; simp at mem
  | cons first rest ih =>
    intro number mem
    simp only [highest]
    rcases List.mem_cons.mp mem with same | later
    · rw [same]
      exact Nat.le_max_left first (highest rest)
    · exact Nat.le_trans (ih number later) (Nat.le_max_right first (highest rest))

/-- A created notice's number is above the number of every notice under the
key, whoever filed it, whatever its status and whenever it was stamped. -/
theorem nextNumber_above_all (store : List Notice) (key : String) :
    ∀ notice ∈ store, notice.key = key → notice.number < nextNumber store key := by
  intro notice mem sameKey
  have kept : notice ∈ underKey store key := by
    unfold underKey
    exact List.mem_filter.mpr ⟨mem, by simp [sameKey]⟩
  have atMost := le_highest ((underKey store key).map (·.number)) notice.number
    (List.mem_map.mpr ⟨notice, kept, rfl⟩)
  unfold nextNumber
  omega

/-- Numbering starts at `#1`. -/
theorem nextNumber_positive (store : List Notice) (key : String) :
    0 < nextNumber store key := by
  unfold nextNumber
  omega

/-- A created notice's number is new under the key in the state the filing
read, so its insert does not meet the unique `notice_id`. The node's clock
plays no part: the number is read by `number`, not by time. Numbers can come
back: once the key's highest-numbered notices are deleted, the next filing
takes the number above the highest that is left. -/
theorem nextNumber_is_new (store : List Notice) (key : String) :
    ∀ notice ∈ store, notice.key = key → notice.number ≠ nextNumber store key := by
  intro notice mem sameKey
  have below := nextNumber_above_all store key notice mem sameKey
  omega

structure FilingInput where
  store : List Notice
  caller : String
  key : String
  deriving ToJson

def agentA : String := "did:example:agent-a"
def agentB : String := "did:example:agent-b"

def notice (key : String) (number : Nat) (agent : String) (status : NoticeStatus) : Notice :=
  ⟨key, number, agent, status⟩

/-- A first filing; a refiling by the same Agent and by another; each status
of an earlier notice; another key; several open notices of one Agent; numbers
not in filing order; a long history with its highest number newest and, after
the clock went back, oldest, which numbers alike; and two Agents with notices
under two keys, interleaved. -/
@[conformance_family]
def filings : Family FilingInput Outcome where
  inputs :=
    [ ⟨[], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 1 agentA .«open»], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 1 agentB .«open»], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 2 agentB .«open», notice "nightly-build" 1 agentA .«open»],
        agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 2 agentB .«open», notice "nightly-build" 1 agentA .«open»],
        agentB, "nightly-build"⟩
    , ⟨[notice "nightly-build" 1 agentA .acknowledged], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 1 agentA .dismissed], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 1 agentA .expired], agentA, "nightly-build"⟩
    , ⟨[notice "backup" 4 agentA .«open»], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 3 agentB .dismissed, notice "nightly-build" 2 agentA .«open»,
        notice "nightly-build" 1 agentA .«open»], agentA, "nightly-build"⟩
    , ⟨[notice "nightly-build" 7 agentA .dismissed, notice "nightly-build" 9 agentB .expired,
        notice "nightly-build" 8 agentA .dismissed], agentA, "nightly-build"⟩
    , ⟨(List.range 12).reverse.map fun n => notice "nightly-build" (n + 1) agentA .dismissed,
        agentA, "nightly-build"⟩
    , ⟨(List.range 9).map fun n => notice "nightly-build" (n + 1) agentA .dismissed,
        agentA, "nightly-build"⟩
    , ⟨[notice "backup" 9 agentA .«open», notice "nightly-build" 2 agentA .dismissed,
        notice "backup" 8 agentB .«open», notice "nightly-build" 1 agentB .«open»],
        agentA, "nightly-build"⟩
    , ⟨[notice "backup" 9 agentA .«open», notice "nightly-build" 2 agentA .dismissed,
        notice "backup" 8 agentB .«open», notice "nightly-build" 1 agentB .«open»],
        agentB, "nightly-build"⟩
    , ⟨[notice "backup" 9 agentA .«open», notice "nightly-build" 2 agentA .dismissed,
        notice "backup" 8 agentB .«open», notice "nightly-build" 1 agentB .«open»],
        agentA, "backup"⟩
    , ⟨[notice "backup" 9 agentA .«open», notice "nightly-build" 2 agentA .dismissed,
        notice "backup" 8 agentB .«open», notice "nightly-build" 1 agentB .«open»],
        agentB, "backup"⟩ ]
  model := fun input => file input.store input.caller input.key

end Tool

/-! ## The `inbox_actor` -/

namespace Actor

/-- The two actions the actor applies. -/
inductive Action where
  | acknowledge
  | dismiss
  deriving DecidableEq, Repr, ToJson

/-- `next_status`: acknowledging moves only an open notice, dismissing an
open or an acknowledged one; anything else is left as it is. -/
@[conformance_function]
def nextStatus (action : Action) (status : NoticeStatus) : Option NoticeStatus :=
  match action, status with
  | .acknowledge, .«open» => some .acknowledged
  | .dismiss, .«open» => some .dismissed
  | .dismiss, .acknowledged => some .dismissed
  | _, _ => none

/-- How far along a notice is. -/
def rank : NoticeStatus → Nat
  | .«open» => 0
  | .acknowledged => 1
  | .dismissed => 2
  | .expired => 2

/-- An action only moves a notice forward. -/
theorem nextStatus_moves_forward (action : Action) (status next : NoticeStatus)
    (moved : nextStatus action status = some next) : rank status < rank next := by
  revert moved
  cases action <;> cases status <;> cases next <;> decide

/-- No action opens a notice. -/
theorem nextStatus_never_opens (action : Action) (status : NoticeStatus) :
    nextStatus action status ≠ some .«open» := by
  cases action <;> cases status <;> decide

/-- A dismissed or expired notice stays as it is. -/
theorem closed_notice_is_final (action : Action) :
    nextStatus action .dismissed = none ∧ nextStatus action .expired = none := by
  cases action <;> decide

/-- The same action a second time changes nothing more. -/
theorem nextStatus_once (action : Action) (status next : NoticeStatus)
    (moved : nextStatus action status = some next) : nextStatus action next = none := by
  revert moved
  cases action <;> cases status <;> cases next <;> decide

/-- An action's `action` text: one of the two, or anything else. -/
inductive ActionText where
  | acknowledge
  | dismiss
  | other
  deriving DecidableEq, Repr, ToJson

def ActionText.known : ActionText → Option Action
  | .acknowledge => some .acknowledge
  | .dismiss => some .dismiss
  | .other => none

/-- A pending action once applied: its status, and its notice's status
after, `none` when there is no such notice. -/
structure Settlement where
  action : ActionStatus
  notice : Option NoticeStatus
  deriving DecidableEq, Repr, ToJson

/-- `apply` on one pending action whose notice is `found` in `status`: an
action naming no notice, or an unknown action, is refused and the notice left
alone; otherwise the notice moves by `nextStatus` and the action is applied,
also when the notice did not move. -/
@[conformance_function]
def settle (action : ActionText) (found : Bool) (status : NoticeStatus) : Settlement :=
  if found then
    match action.known with
    | some known => ⟨.applied, some ((nextStatus known status).getD status)⟩
    | none => ⟨.refused, some status⟩
  else ⟨.refused, none⟩

theorem settle_refused_iff (action : ActionText) (found : Bool) (status : NoticeStatus) :
    (settle action found status).action = .refused ↔ found = false ∨ action = .other := by
  cases action <;> cases found <;> cases status <;> decide

/-- Applying an action never opens a notice that was not open. -/
theorem settle_never_reopens (action : ActionText) (found : Bool) (status : NoticeStatus)
    (reopened : (settle action found status).notice = some .«open») : status = .«open» := by
  revert reopened
  cases action <;> cases found <;> cases status <;> decide

/-- An action never moves a notice backwards. -/
theorem settle_moves_forward (action : ActionText) (found : Bool) (status next : NoticeStatus)
    (after : (settle action found status).notice = some next) : rank status ≤ rank next := by
  revert after
  cases action <;> cases found <;> cases status <;> cases next <;> decide

def daySeconds : Nat := 86400

/-- `KEEP_DAYS`. -/
def keepDays : Nat := 30

def keepSeconds : Nat := keepDays * daySeconds

/-- `expiry::sweep` at `now`: an open notice whose `expires_at` is before
`now` becomes `expired`, with `updated_at` set to `now`. -/
def expires (status : NoticeStatus) (expiresAt now : Nat) : Bool :=
  status.isOpen && decide (expiresAt < now)

/-- `prune::prune` at `now` on a notice: a dismissed or expired one whose
`updated_at` is before `now` less 30 days is deleted. The subtraction stops at
zero, as `saturating_sub` does. -/
def prunesNotice (status : NoticeStatus) (updatedAt now : Nat) : Bool :=
  status.closed && decide (updatedAt < now - keepSeconds)

/-- `prune::prune` at `now` on an action: an applied or refused one whose
`applied_at` is before `now` less 30 days is deleted. -/
def prunesAction (status : ActionStatus) (appliedAt now : Nat) : Bool :=
  status.settled && decide (appliedAt < now - keepSeconds)

/-- The sweep expires only open notices whose expiry has passed. -/
theorem expires_only_open_past (status : NoticeStatus) (expiresAt now : Nat)
    (expired : expires status expiresAt now = true) :
    status = .«open» ∧ expiresAt < now := by
  simp only [expires, Bool.and_eq_true, decide_eq_true_eq] at expired
  exact ⟨(NoticeStatus.isOpen_iff status).mp expired.1, expired.2⟩

/-- Pruning never deletes an open or an acknowledged notice, however old. -/
theorem prune_keeps_open_and_acknowledged (updatedAt now : Nat) :
    prunesNotice .«open» updatedAt now = false ∧
      prunesNotice .acknowledged updatedAt now = false :=
  ⟨rfl, rfl⟩

/-- An open notice whose expiry has not passed is neither expired nor
deleted. -/
theorem open_unexpired_notice_is_kept (expiresAt updatedAt now : Nat)
    (unexpired : now ≤ expiresAt) :
    expires .«open» expiresAt now = false ∧ prunesNotice .«open» updatedAt now = false := by
  refine ⟨?_, rfl⟩
  have notPast : ¬ expiresAt < now := Nat.not_lt.mpr unexpired
  simp [expires, NoticeStatus.isOpen, notPast]

/-- Pruning deletes a notice only once it has been closed for more than 30
days. -/
theorem pruned_notice_closed_long_ago (status : NoticeStatus) (updatedAt now : Nat)
    (pruned : prunesNotice status updatedAt now = true) :
    (status = .dismissed ∨ status = .expired) ∧ updatedAt + keepSeconds < now := by
  simp only [prunesNotice, Bool.and_eq_true, decide_eq_true_eq] at pruned
  have older := pruned.2
  exact ⟨(NoticeStatus.closed_iff status).mp pruned.1, by omega⟩

/-- An expired notice is pruned only more than 30 days after its
`updated_at`. That this is 30 days after it expired rests on the sweep
stamping `updated_at` with the time it expires the notice: the model does not
hold that stamp; the actor's replay asserts it. -/
theorem expired_notice_kept_thirty_days (expiredAt now : Nat)
    (pruned : prunesNotice .expired expiredAt now = true) : expiredAt + keepSeconds < now :=
  (pruned_notice_closed_long_ago .expired expiredAt now pruned).2

/-- Pruning never deletes a pending action, however old. -/
theorem pending_action_is_never_pruned (appliedAt now : Nat) :
    prunesAction .pending appliedAt now = false :=
  rfl

/-- Pruning deletes an action only once it has been settled for more than 30
days, so the record of an acknowledge or dismiss is kept that long. -/
theorem pruned_action_settled_long_ago (status : ActionStatus) (appliedAt now : Nat)
    (pruned : prunesAction status appliedAt now = true) :
    status ≠ .pending ∧ appliedAt + keepSeconds < now := by
  simp only [prunesAction, Bool.and_eq_true, decide_eq_true_eq] at pruned
  have older := pruned.2
  refine ⟨?_, by omega⟩
  intro pending
  subst pending
  exact absurd pruned.1 (by decide)

/-- 2026-12-17T12:00:00Z, the time the plugins' own tests use. -/
def sampleNow : Nat := 1797508800

structure ExpiryInput where
  status : NoticeStatus
  expiresAt : Nat
  now : Nat
  deriving ToJson

/-- Each status, with an expiry an hour and a second before `now`, at it, and
a second and an hour after. -/
@[conformance_family]
def expiry : Family ExpiryInput Bool where
  inputs :=
    ([.«open», .acknowledged, .dismissed, .expired] : List NoticeStatus).flatMap fun status =>
      [sampleNow - 3600, sampleNow - 1, sampleNow, sampleNow + 1, sampleNow + 3600].map
        fun expiresAt => (⟨status, expiresAt, sampleNow⟩ : ExpiryInput)
  model := fun input => expires input.status input.expiresAt input.now

structure NoticePruneInput where
  status : NoticeStatus
  updatedAt : Nat
  now : Nat
  deriving ToJson

/-- Each status, closed a second more than 30 days ago, exactly 30 days ago,
an hour ago and now; and times near the epoch, where the cut-off stops at
zero. -/
@[conformance_family]
def noticePruning : Family NoticePruneInput Bool where
  inputs :=
    (([.«open», .acknowledged, .dismissed, .expired] : List NoticeStatus).flatMap fun status =>
      [sampleNow - keepSeconds - 1, sampleNow - keepSeconds, sampleNow - 3600, sampleNow].map
        fun updatedAt => (⟨status, updatedAt, sampleNow⟩ : NoticePruneInput)) ++
    ([⟨.dismissed, 0, 0⟩, ⟨.dismissed, 0, keepSeconds⟩, ⟨.dismissed, 0, keepSeconds + 1⟩,
      ⟨.«open», 0, keepSeconds + 1⟩] : List NoticePruneInput)
  model := fun input => prunesNotice input.status input.updatedAt input.now

structure ActionPruneInput where
  status : ActionStatus
  appliedAt : Nat
  now : Nat
  deriving ToJson

/-- As `noticePruning`, for actions. -/
@[conformance_family]
def actionPruning : Family ActionPruneInput Bool where
  inputs :=
    (([.pending, .applied, .refused] : List ActionStatus).flatMap fun status =>
      [sampleNow - keepSeconds - 1, sampleNow - keepSeconds, sampleNow - 3600, sampleNow].map
        fun appliedAt => (⟨status, appliedAt, sampleNow⟩ : ActionPruneInput)) ++
    ([⟨.applied, 0, 0⟩, ⟨.applied, 0, keepSeconds⟩, ⟨.refused, 0, keepSeconds + 1⟩,
      ⟨.pending, 0, keepSeconds + 1⟩] : List ActionPruneInput)
  model := fun input => prunesAction input.status input.appliedAt input.now

end Actor

end Packs.Inbox
