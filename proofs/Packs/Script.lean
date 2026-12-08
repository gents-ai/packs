import Proofs.Conformance.Family

/-! The `script` plugin of `packs/core/script` (`plugins/script/source`): what
a call runs, whether the caller's tools are reachable, the console budget, the
bounds of `wait`, and how a host call's return code is read. -/

namespace Packs.Script

open Lean Conformance

/-- The `discover` field of a request. -/
inductive DiscoverArg where
  | absent
  | null
  | text
  /-- Any JSON value that is neither null nor a string. -/
  | other
  deriving DecidableEq, Repr, ToJson

/-- What a call does. -/
inductive Mode where
  | help
  | discover
  /-- Refused: `discover` is not a string. -/
  | discoverInvalid
  | run
  /-- Refused: `script` is not a string. -/
  | scriptInvalid
  deriving DecidableEq, Repr, ToJson

/-- `run` reads `help` first, then `discover`, then `script`. -/
@[conformance_function]
def mode (helpIsText : Bool) (discover : DiscoverArg) (scriptIsText : Bool) : Mode :=
  if helpIsText then .help else
  match discover with
  | .text => .discover
  | .other => .discoverInvalid
  | .absent | .null => if scriptIsText then .run else .scriptInvalid

/-- A boolean field of a request: left out, `false` or `true`. -/
inductive Flag where
  | absent
  | off
  | on
  deriving DecidableEq, Repr, ToJson

/-- The caller's tools are reachable when the configuration grants
`tool_calls` and the call does not opt out with `with_tools: false`. -/
@[conformance_function]
def toolsEnabled (toolCalls withTools : Flag) : Bool :=
  toolCalls == .on && withTools != .off

/-- Characters of console output a call keeps. -/
def consoleChars : Nat := 64 * 1024

/-- The console after some prints: lines kept, their characters, the room
left, and lines counted instead of kept. -/
structure Console where
  kept : Nat
  chars : Nat
  room : Nat
  omitted : Nat
  deriving Repr

def Console.empty : Console := ⟨0, 0, consoleChars, 0⟩

/-- One printed line of `len` characters: kept while it fits and nothing has
been omitted yet, counted otherwise. -/
def Console.print (c : Console) (len : Nat) : Console :=
  if c.omitted > 0 || len > c.room then { c with omitted := c.omitted + 1 }
  else { c with kept := c.kept + 1, chars := c.chars + len, room := c.room - len }

def printAll (lens : List Nat) : Console :=
  lens.foldl Console.print Console.empty

structure ConsoleInput where
  lineChars : List Nat
  deriving ToJson

structure ConsoleOutput where
  kept : Nat
  omitted : Nat
  deriving ToJson, DecidableEq, Repr

/-- Nothing printed, lines that fit, a line that fills the budget exactly, one
character too many, and lines after an omitted one. -/
@[conformance_family]
def consoleLines : Family ConsoleInput ConsoleOutput where
  inputs :=
    [ ⟨[]⟩, ⟨[5]⟩, ⟨[5, 70000, 5]⟩, ⟨[65536]⟩, ⟨[65537]⟩, ⟨[65536, 0, 1]⟩
    , ⟨[65535, 1, 1, 0]⟩, ⟨[30000, 30000, 30000, 1]⟩, ⟨[0, 0, 0]⟩ ]
  model := fun i => let c := printAll i.lineChars; ⟨c.kept, c.omitted⟩

/-- Seconds `wait` gives `process wait` for a timeout in milliseconds: rounded
up, and at least one. -/
def waitTimeoutSecs (timeoutMs : Nat) : Nat :=
  max 1 ((timeoutMs + 999) / 1000)

structure WaitInput where
  timeoutMs : Nat
  deriving ToJson

@[conformance_family]
def processWaitSecs : Family WaitInput Nat where
  inputs := [⟨0⟩, ⟨1⟩, ⟨999⟩, ⟨1000⟩, ⟨1001⟩, ⟨60000⟩, ⟨61001⟩]
  model := fun i => waitTimeoutSecs i.timeoutMs

/-- The first pause between two reads of a run, and the longest. -/
def firstPause : Nat := 500
def maxPause : Nat := 10000

def nextPause (pause : Nat) : Nat := min (pause * 2) maxPause

/-- The sleeps `wait` makes on a run that never ends, from `waited`
milliseconds in: each the pause or what is left of the timeout, none once the
timeout is spent. -/
def pollSleepsFrom (timeoutMs : Nat) : Nat → Nat → Nat → List Nat
  | 0, _, _ => []
  | fuel + 1, pause, waited =>
    let step := min pause (timeoutMs - waited)
    if step = 0 then [] else step :: pollSleepsFrom timeoutMs fuel (nextPause pause) (waited + step)

def pollSleeps (timeoutMs : Nat) : List Nat :=
  pollSleepsFrom timeoutMs timeoutMs firstPause 0

@[conformance_family]
def agentPollSleeps : Family WaitInput (List Nat) where
  inputs := [⟨0⟩, ⟨1⟩, ⟨500⟩, ⟨501⟩, ⟨1500⟩, ⟨3500⟩, ⟨60000⟩]
  model := fun i => pollSleeps i.timeoutMs

/-- How the guest reads the return code of a host call. -/
inductive HostCode where
  /-- The invocation has stopped: the script is cancelled. -/
  | stopped
  /-- The request passed the host's size limit: only this call fails. -/
  | tooLarge
  /-- Another refusal of this one call. -/
  | refused
  /-- The length of the answer to read. -/
  | answer
  deriving DecidableEq, Repr, ToJson

def hostCode (code : Int) : HostCode :=
  if code = -2 then .stopped
  else if code = -4 then .tooLarge
  else if code < 0 then .refused
  else .answer

structure HostCodeInput where
  code : Int
  deriving ToJson

@[conformance_family]
def hostCallCode : Family HostCodeInput HostCode where
  inputs := [⟨-2147483648⟩, ⟨-5⟩, ⟨-4⟩, ⟨-3⟩, ⟨-2⟩, ⟨-1⟩, ⟨0⟩, ⟨1⟩, ⟨1048576⟩, ⟨2147483647⟩]
  model := fun i => hostCode i.code

/-- Help answers whatever else the call carries. -/
theorem help_wins (discover : DiscoverArg) (scriptIsText : Bool) :
    mode true discover scriptIsText = .help := rfl

/-- JavaScript runs only for a call with a script and no help or discover. -/
theorem run_requires_script (helpIsText : Bool) (discover : DiscoverArg) (scriptIsText : Bool)
    (runs : mode helpIsText discover scriptIsText = .run) :
    helpIsText = false ∧ scriptIsText = true ∧ (discover = .absent ∨ discover = .null) := by
  revert runs
  cases helpIsText <;> cases discover <;> cases scriptIsText <;> decide

/-- A null `discover` is a call without one. -/
theorem null_discover_is_absent (helpIsText scriptIsText : Bool) :
    mode helpIsText .null scriptIsText = mode helpIsText .absent scriptIsText := by
  cases helpIsText <;> rfl

/-- Tools are reachable only under the configuration's grant: no call field
enables them. -/
theorem tools_require_grant (toolCalls withTools : Flag)
    (enabled : toolsEnabled toolCalls withTools = true) : toolCalls = .on := by
  revert enabled
  cases toolCalls <;> cases withTools <;> decide

/-- `with_tools: false` is compute-only under any configuration. -/
theorem opt_out_is_compute_only (toolCalls : Flag) : toolsEnabled toolCalls .off = false := by
  cases toolCalls <;> rfl

/-- What every print preserves: the kept characters and the room left are the
whole budget. -/
def Console.Sound (c : Console) : Prop :=
  c.chars + c.room = consoleChars

theorem Console.print_sound (c : Console) (len : Nat) (sound : c.Sound) : (c.print len).Sound := by
  unfold Console.print Console.Sound at *
  split
  · exact sound
  · rename_i fits
    simp at fits
    simp only
    omega

theorem Console.print_counts (c : Console) (len : Nat) :
    (c.print len).kept + (c.print len).omitted = c.kept + c.omitted + 1 := by
  unfold Console.print
  split <;> simp only <;> omega

/-- Once a line is omitted every later line is. -/
theorem Console.print_omitted_sticky (c : Console) (len : Nat) (omitted : c.omitted > 0) :
    (c.print len).kept = c.kept ∧ (c.print len).omitted = c.omitted + 1 := by
  unfold Console.print
  simp [omitted]

private theorem foldl_sound (lens : List Nat) (c : Console) (sound : c.Sound) :
    (lens.foldl Console.print c).Sound := by
  induction lens generalizing c with
  | nil => exact sound
  | cons len rest ih => exact ih _ (Console.print_sound c len sound)

private theorem foldl_counts (lens : List Nat) (c : Console) :
    (lens.foldl Console.print c).kept + (lens.foldl Console.print c).omitted
      = c.kept + c.omitted + lens.length := by
  induction lens generalizing c with
  | nil => rfl
  | cons len rest ih =>
    simp only [List.foldl_cons, List.length_cons]
    rw [ih, Console.print_counts]
    omega

/-- However much a script prints, the console lines it keeps hold at most the
budget, so printing cannot push a result over the plugin's output limit. -/
theorem printAll_within_budget (lens : List Nat) : (printAll lens).chars ≤ consoleChars := by
  have sound := foldl_sound lens Console.empty rfl
  unfold Console.Sound at sound
  unfold printAll
  omega

/-- Every printed line is kept or counted. -/
theorem printAll_counts_every_line (lens : List Nat) :
    (printAll lens).kept + (printAll lens).omitted = lens.length := by
  have counts := foldl_counts lens Console.empty
  simpa [printAll, Console.empty] using counts

/-- `process wait` always gets a positive timeout that covers the one asked for. -/
theorem waitTimeoutSecs_pos (timeoutMs : Nat) : 1 ≤ waitTimeoutSecs timeoutMs := by
  unfold waitTimeoutSecs
  omega

theorem waitTimeoutSecs_covers (timeoutMs : Nat) : timeoutMs ≤ 1000 * waitTimeoutSecs timeoutMs := by
  unfold waitTimeoutSecs
  omega

theorem nextPause_le_max (pause : Nat) : nextPause pause ≤ maxPause := by
  unfold nextPause
  omega

private theorem pollSleepsFrom_sum (timeoutMs fuel pause waited : Nat) :
    (pollSleepsFrom timeoutMs fuel pause waited).sum ≤ timeoutMs - waited := by
  induction fuel generalizing pause waited with
  | zero => simp [pollSleepsFrom]
  | succ fuel ih =>
    simp only [pollSleepsFrom]
    split
    · simp
    · have rest := ih (nextPause pause) (waited + min pause (timeoutMs - waited))
      simp only [List.sum_cons]
      omega

private theorem pollSleepsFrom_bounded (timeoutMs fuel pause waited : Nat) (bound : pause ≤ maxPause) :
    ∀ sleep ∈ pollSleepsFrom timeoutMs fuel pause waited, 0 < sleep ∧ sleep ≤ maxPause := by
  induction fuel generalizing pause waited with
  | zero => simp [pollSleepsFrom]
  | succ fuel ih =>
    simp only [pollSleepsFrom]
    split
    · simp
    · intro sleep member
      rcases List.mem_cons.mp member with head | tail
      · omega
      · exact ih _ _ (nextPause_le_max pause) sleep tail

/-- `wait` never sleeps past its timeout in total. -/
theorem pollSleeps_within_timeout (timeoutMs : Nat) : (pollSleeps timeoutMs).sum ≤ timeoutMs := by
  have sum := pollSleepsFrom_sum timeoutMs timeoutMs firstPause 0
  unfold pollSleeps
  omega

/-- Every sleep of `wait` is positive and at most the longest pause, so a
stop reaches a waiting script within that pause. -/
theorem pollSleeps_bounded (timeoutMs : Nat) :
    ∀ sleep ∈ pollSleeps timeoutMs, 0 < sleep ∧ sleep ≤ maxPause :=
  pollSleepsFrom_bounded timeoutMs timeoutMs firstPause 0 (by decide)

/-- Only the host's stop code cancels the script. -/
theorem stopped_iff (code : Int) : hostCode code = .stopped ↔ code = -2 := by
  unfold hostCode
  split
  · simp [*]
  · split
    · simp [*]
    · split <;> simp [*]

/-- The guest reads an answer exactly for a non-negative code, so it never
sizes its read buffer from a refusal. -/
theorem answer_iff (code : Int) : hostCode code = .answer ↔ 0 ≤ code := by
  unfold hostCode
  split
  · simp; omega
  · split
    · simp; omega
    · split
      · simp; omega
      · simp; omega

end Packs.Script
