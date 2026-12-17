import Proofs.Conformance.Family

/-! The decisions of the `ocr` plugin (`packs/core/ocr`) that need no
document: which options a call accepts, which pages a selection reads and in
what order, how a plan splits a file into ranges, when OCR runs and whether a
page may leave the machine for the remote backend, and what one call does with
a unit of Markdown that does or does not fit its output budget.

Page numbers and byte counts are naturals; the plugin holds them in `u32`,
`u64` and `usize`, which no admitted value overflows. -/

namespace Packs.Ocr

open Lean (ToJson)

/-- The highest page number a selection may name (`input::MAX_PAGE`). -/
def maxPage : Nat := 1000000

/-- Most ranges one selection may hold (`input::MAX_RANGES`). -/
def maxRanges : Nat := 1000

/-- Most JSON bytes of content one call returns (`model::OUTPUT_CAP_BYTES`),
under the plugin's 4 MiB output ceiling. -/
def outputCapBytes : Nat := 3800000

/-- The plugin's output ceiling: `limits.max_output_mib` of the manifest. -/
def outputCeilingBytes : Nat := 4 * 1024 * 1024

/-- Seconds after which a call starts no further unit
(`input::DEFAULT_MAX_SECONDS`), under the plugin's wall clock. -/
def maxSecondsCap : Nat := 860

/-- The plugin's wall clock: `limits.wall_clock_secs` of the manifest. -/
def wallClockSeconds : Nat := 900

/-- Most ranges a plan splits one file into (`plan::MAX_CHUNKS`). -/
def maxChunks : Nat := 64

/-! ## OCR modes -/

inductive OcrMode where
  | auto
  | always
  | never
  deriving DecidableEq, Repr, ToJson

/-- Whether a page is read with OCR (`input::OcrMode::wants`); `scanned` is
whether the page has no usable text layer. -/
@[conformance_function]
def wantsOcr (ocrMode : OcrMode) (scanned : Bool) : Bool :=
  match ocrMode with
  | .always => true
  | .never => false
  | .auto => scanned

/-- `never` disables OCR whatever the page holds. -/
theorem wantsOcr_never (scanned : Bool) : wantsOcr .never scanned = false := rfl

/-- `auto` leaves a page with a text layer to its text. -/
theorem wantsOcr_auto_keeps_text : wantsOcr .auto false = false := rfl

/-- What the request says about the remote backend; `unset` leaves it out. -/
inductive RemoteRequest where
  | unset
  | auto
  | off
  | force
  deriving DecidableEq, Repr, ToJson

inductive RemoteOcr where
  | auto
  | off
  | force
  deriving DecidableEq, Repr, ToJson

/-- The remote OCR mode a call runs with (`input::Input::options`); `offered`
is whether the host offered model calls, which it does only when the pack's
remote OCR slot is bound. -/
@[conformance_function]
def effectiveRemoteOcr (offered : Bool) (requested : RemoteRequest) : RemoteOcr :=
  if !offered then .off
  else match requested with
    | .unset | .auto => .auto
    | .off => .off
    | .force => .force

/-- Without the host's offer nothing is sent to a remote backend, whatever the
request asks for. -/
theorem effectiveRemoteOcr_needs_offer (requested : RemoteRequest) :
    effectiveRemoteOcr false requested = .off := rfl

/-- A request that turns the remote backend off keeps every page local. -/
theorem effectiveRemoteOcr_off_stays_off (offered : Bool) :
    effectiveRemoteOcr offered .off = .off := by
  cases offered <;> rfl

/-! ## Options -/

structure OptionsRequest where
  maxImagePx : Option Nat
  minFigurePx : Option Nat
  maxBytes : Option Nat
  maxSeconds : Option Nat
  /-- Whether the call carries a cursor. -/
  cursor : Bool
  /-- Whether the call asks for a plan instead of the content. -/
  plan : Bool
  deriving Repr, ToJson

inductive OptionsVerdict where
  | admitted
  | maxImagePx
  | minFigurePx
  | maxBytes
  | maxSeconds
  /-- A plan has no cursor. -/
  | planCursor
  deriving DecidableEq, Repr, ToJson

/-- The verdict and, when admitted, the sizes the call runs with (zero
otherwise). -/
structure Options where
  verdict : OptionsVerdict
  maxImagePx : Nat
  minFigurePx : Nat
  maxBytes : Nat
  maxSeconds : Nat
  deriving DecidableEq, Repr, ToJson

def Options.refuse (verdict : OptionsVerdict) : Options := ⟨verdict, 0, 0, 0, 0⟩

/-- The sizes a call runs with, or the first option out of its range
(`input::Input::options`). -/
def options (request : OptionsRequest) : Options :=
  let maxImagePx := request.maxImagePx.getD 2000
  let minFigurePx := request.minFigurePx.getD 96
  let maxBytes := request.maxBytes.getD outputCapBytes
  let maxSeconds := request.maxSeconds.getD maxSecondsCap
  if ¬(256 ≤ maxImagePx ∧ maxImagePx ≤ 4096) then .refuse .maxImagePx
  else if ¬(1 ≤ minFigurePx ∧ minFigurePx ≤ 4096) then .refuse .minFigurePx
  else if ¬(4096 ≤ maxBytes ∧ maxBytes ≤ outputCapBytes) then .refuse .maxBytes
  else if ¬(1 ≤ maxSeconds ∧ maxSeconds ≤ maxSecondsCap) then .refuse .maxSeconds
  else if request.cursor = true ∧ request.plan = true then .refuse .planCursor
  else ⟨.admitted, maxImagePx, minFigurePx, maxBytes, maxSeconds⟩

/-- Every size an admitted call runs with is inside its range: the output
budget is under the output ceiling and the time budget under the wall clock,
whatever the request holds. -/
theorem options_admitted_bounds (request : OptionsRequest)
    (admitted : (options request).verdict = .admitted) :
    256 ≤ (options request).maxImagePx ∧ (options request).maxImagePx ≤ 4096
      ∧ 1 ≤ (options request).minFigurePx ∧ (options request).minFigurePx ≤ 4096
      ∧ 4096 ≤ (options request).maxBytes ∧ (options request).maxBytes < outputCeilingBytes
      ∧ 1 ≤ (options request).maxSeconds ∧ (options request).maxSeconds < wallClockSeconds := by
  unfold options at admitted ⊢
  simp only at admitted ⊢
  split
  · rename_i refused; simp [refused, Options.refuse] at admitted
  · split
    · rename_i _ refused; simp [*, Options.refuse] at admitted
    · split
      · simp [*, Options.refuse] at admitted
      · split
        · simp [*, Options.refuse] at admitted
        · split
          · simp [*, Options.refuse] at admitted
          · simp only [outputCapBytes, maxSecondsCap, outputCeilingBytes, wallClockSeconds] at *
            omega

/-- A plan is never continued by a cursor. -/
theorem options_plan_has_no_cursor (request : OptionsRequest)
    (admitted : (options request).verdict = .admitted) :
    ¬(request.cursor = true ∧ request.plan = true) := by
  intro both
  unfold options at admitted
  simp only at admitted
  repeat' split at admitted
  all_goals simp_all [Options.refuse]

/-! ## Page selection -/

/-- Pages `lo` to `hi`, 1-based, both included. -/
structure PageRange where
  lo : Nat
  hi : Nat
  deriving DecidableEq, Repr, ToJson

def PageRange.admitted (range : PageRange) : Bool :=
  decide (1 ≤ range.lo) && decide (range.lo ≤ range.hi) && decide (range.hi ≤ maxPage)

def PageRange.contains (range : PageRange) (page : Nat) : Bool :=
  decide (range.lo ≤ page) && decide (page ≤ range.hi)

/-- Whether a `pages` list is accepted (`input::PageSel::parse`). -/
def selectionAdmitted (ranges : List PageRange) : Bool :=
  !ranges.isEmpty && decide (ranges.length ≤ maxRanges) && ranges.all PageRange.admitted

/-- Whether a selection reads `page` (`input::PageSel::contains`). -/
def selects (ranges : List PageRange) (page : Nat) : Bool :=
  ranges.any (·.contains page)

/-- The first selected page from `start` on (`input::PageSel::next_from`). -/
def nextFrom : List PageRange → Nat → Option Nat
  | [], _ => none
  | range :: rest, start =>
      if start ≤ range.hi then
        match nextFrom rest start with
        | none => some (max range.lo start)
        | some other => some (min (max range.lo start) other)
      else nextFrom rest start

/-- The first page from `start` on that a call reads, up to the document's
last page; without a selection every page is read
(`input::Options::next_selected`). -/
def nextSelected (selection : Option (List PageRange)) (start total : Nat) : Option Nat :=
  let candidate := match selection with
    | none => some start
    | some ranges => nextFrom ranges start
  match candidate with
  | none => none
  | some page => if 1 ≤ page ∧ page ≤ total then some page else none

/-- The next page is selected and not before `start`: reading never goes back
and never reads a page the selection leaves out. -/
theorem nextFrom_sound (ranges : List PageRange) (start page : Nat)
    (ordered : ∀ range ∈ ranges, range.lo ≤ range.hi)
    (next : nextFrom ranges start = some page) :
    start ≤ page ∧ selects ranges page = true := by
  induction ranges generalizing page with
  | nil => simp [nextFrom] at next
  | cons range rest ih =>
    have here : range.lo ≤ range.hi := ordered range (List.mem_cons_self _ _)
    have later : ∀ r ∈ rest, r.lo ≤ r.hi := fun r member =>
      ordered r (List.mem_cons_of_mem _ member)
    simp only [nextFrom] at next
    simp only [selects, List.any_cons, Bool.or_eq_true, PageRange.contains,
      Bool.and_eq_true, decide_eq_true_eq]
    split at next
    · rename_i reaches
      split at next
      · cases next
        exact ⟨by omega, .inl (by omega)⟩
      · rename_i other found
        have tail := ih other later found
        cases next
        by_cases first : max range.lo start ≤ other
        · exact ⟨by omega, .inl (by omega)⟩
        · have same : min (max range.lo start) other = other := by omega
          rw [same]
          exact ⟨tail.1, .inr tail.2⟩
    · have tail := ih page later next
      exact ⟨tail.1, .inr tail.2⟩

/-- No selected page is skipped: the next page is at or before every selected
page from `start` on. With `nextFrom_sound`, a reader that follows it visits
every selected page once, in order. -/
theorem nextFrom_least (ranges : List PageRange) (start page : Nat)
    (selected : selects ranges page = true) (after : start ≤ page) :
    ∃ next, nextFrom ranges start = some next ∧ next ≤ page := by
  induction ranges with
  | nil => simp [selects] at selected
  | cons range rest ih =>
    simp only [selects, List.any_cons, Bool.or_eq_true, PageRange.contains,
      Bool.and_eq_true, decide_eq_true_eq] at selected
    simp only [nextFrom]
    split
    · split
      · rename_i missing
        rcases selected with inside | later
        · exact ⟨_, rfl, by omega⟩
        · obtain ⟨next, found, _⟩ := ih later
          rw [missing] at found
          cases found
      · rename_i other found
        rcases selected with inside | later
        · exact ⟨_, rfl, by omega⟩
        · obtain ⟨next, again, least⟩ := ih later
          rw [found] at again
          cases again
          exact ⟨_, rfl, by omega⟩
    · rcases selected with inside | later
      · omega
      · exact ih later

/-- The page a call reads next is a page of the document. -/
theorem nextSelected_in_document (selection : Option (List PageRange)) (start total page : Nat)
    (next : nextSelected selection start total = some page) : 1 ≤ page ∧ page ≤ total := by
  unfold nextSelected at next
  simp only at next
  split at next
  · cases next
  · split at next
    · rename_i inside
      cases next
      exact inside
    · cases next

/-! ## Plan ranges -/

/-- Units per range: `per`, widened so a file is split into at most
`maxChunks` ranges. -/
def chunkWidth (count per : Nat) : Nat :=
  max (max per ((count + (maxChunks - 1)) / maxChunks)) 1

/-- Ranges that cover units `1` to `count` once each (`plan::ranges`). -/
def planRanges (count per : Nat) : List PageRange :=
  let width := chunkWidth count per
  (List.range ((count + width - 1) / width)).map fun index =>
    ⟨index * width + 1, min ((index + 1) * width) count⟩

theorem chunkWidth_positive (count per : Nat) : 1 ≤ chunkWidth count per := by
  unfold chunkWidth
  omega

theorem chunkWidth_spans (count per : Nat) : count ≤ maxChunks * chunkWidth count per := by
  unfold chunkWidth maxChunks
  omega

/-- A plan never lists more than `maxChunks` ranges for one file, however
many pages it has. -/
theorem planRanges_length_le (count per : Nat) : (planRanges count per).length ≤ maxChunks := by
  have positive := chunkWidth_positive count per
  have spans := chunkWidth_spans count per
  simp only [planRanges, List.length_map, List.length_range]
  have below : (count + chunkWidth count per - 1) / chunkWidth count per < maxChunks + 1 := by
    apply Nat.div_lt_of_lt_mul
    unfold maxChunks at spans ⊢
    rw [Nat.mul_comm]
    omega
  omega

/-- Every range of a plan names pages of the file and can be passed back as
the `pages` option. -/
theorem planRanges_in_file (count per : Nat) (range : PageRange)
    (member : range ∈ planRanges count per) :
    1 ≤ range.lo ∧ range.lo ≤ range.hi ∧ range.hi ≤ count := by
  have positive := chunkWidth_positive count per
  simp only [planRanges, List.mem_map, List.mem_range] at member
  obtain ⟨index, bound, rfl⟩ := member
  have whole : (index + 1) * chunkWidth count per ≤ count + chunkWidth count per - 1 :=
    (Nat.le_div_iff_mul_le (by omega)).mp bound
  rw [Nat.succ_mul] at whole
  simp only
  rw [Nat.succ_mul]
  omega

/-- Every page of the file is in a range of the plan. -/
theorem planRanges_cover (count per page : Nat) (first : 1 ≤ page) (last : page ≤ count) :
    selects (planRanges count per) page = true := by
  have positive := chunkWidth_positive count per
  have split := Nat.div_add_mod (page - 1) (chunkWidth count per)
  have rest : (page - 1) % chunkWidth count per < chunkWidth count per :=
    Nat.mod_lt _ (by omega)
  rw [Nat.mul_comm] at split
  simp only [selects, planRanges, List.any_map, List.any_eq_true, List.mem_range,
    Function.comp, PageRange.contains, Bool.and_eq_true, decide_eq_true_eq]
  refine ⟨(page - 1) / chunkWidth count per, ?_, ?_, ?_⟩
  · show (page - 1) / chunkWidth count per + 1 ≤ _
    apply (Nat.le_div_iff_mul_le (by omega)).mpr
    rw [Nat.succ_mul]
    omega
  · omega
  · rw [Nat.succ_mul]
    omega

/-! ## The output budget of one call -/

/-- Whether a charge was taken and the bytes used after it. -/
structure Charge where
  accepted : Bool
  used : Nat
  deriving DecidableEq, Repr, ToJson

/-- Charges `bytes` to a call that has used `used` of `cap`
(`model::Budget::charge`). -/
def chargeBudget (cap used bytes : Nat) : Charge :=
  if used + bytes ≤ cap then ⟨true, used + bytes⟩ else ⟨false, used⟩

/-- No charge takes a call over its budget. -/
theorem chargeBudget_within (cap used bytes : Nat) (within : used ≤ cap) :
    (chargeBudget cap used bytes).used ≤ cap := by
  unfold chargeBudget
  split <;> simp only <;> omega

/-- A refused charge leaves the budget as it was. -/
theorem chargeBudget_refused_unchanged (cap used bytes : Nat)
    (refused : (chargeBudget cap used bytes).accepted = false) :
    (chargeBudget cap used bytes).used = used := by
  unfold chargeBudget at refused ⊢
  split
  · rename_i fits
    simp [fits] at refused
  · rfl

inductive Emit where
  /-- The unit is in this call's result. -/
  | added
  /-- The unit is left whole for the next call. -/
  | deferred
  /-- The start of the unit is in this call's result; the next call continues
  inside it. -/
  | cut
  deriving DecidableEq, Repr, ToJson

/-- What a call does with one finished unit of Markdown (`ctx::Ctx::emit`):
`empty` is whether nothing of the unit is left to deliver, `fits` whether the
budget takes what is left, and `first` whether the call has delivered nothing
yet. -/
@[conformance_function]
def emitDecision (empty fits first : Bool) : Emit :=
  if empty || fits then .added
  else if first then .cut
  else .deferred

/-- The first unit of a call is never left for the next call: every call
delivers something, so following the cursor ends. -/
theorem emitDecision_first_progresses (empty fits : Bool) :
    emitDecision empty fits true ≠ .deferred := by
  cases empty <;> cases fits <;> decide

/-- A unit that does not fit is never delivered whole. -/
theorem emitDecision_added_fits (empty fits first : Bool)
    (added : emitDecision empty fits first = .added) : empty = true ∨ fits = true := by
  revert added
  cases empty <;> cases fits <;> cases first <;> decide

end Packs.Ocr

/-! ## Families over the unbounded domains

Sizes, selections and counts are not finite, so their inputs are chosen by
hand: both sides of every bound, each refusal, and selections whose ranges
overlap, touch, repeat and come out of order. -/

namespace Conformance.Packs.Ocr

open _root_.Packs.Ocr

@[conformance_family]
def optionsAdmission : Family OptionsRequest Options where
  inputs :=
    [ ⟨none, none, none, none, false, false⟩
    , ⟨none, none, none, none, true, false⟩
    , ⟨none, none, none, none, false, true⟩
    , ⟨none, none, none, none, true, true⟩
    , ⟨some 256, some 1, some 4096, some 1, false, false⟩
    , ⟨some 4096, some 4096, some 3800000, some 860, true, false⟩
    , ⟨some 255, none, none, none, false, false⟩
    , ⟨some 4097, none, none, none, false, false⟩
    , ⟨some 0, some 0, some 0, some 0, true, true⟩
    , ⟨none, some 0, none, none, false, false⟩
    , ⟨none, some 4097, none, none, false, false⟩
    , ⟨none, none, some 4095, none, false, false⟩
    , ⟨none, none, some 3800001, none, false, false⟩
    , ⟨none, none, some 4194304, none, false, false⟩
    , ⟨none, none, none, some 0, false, false⟩
    , ⟨none, none, none, some 861, false, false⟩
    , ⟨none, none, none, some 900, false, false⟩
    , ⟨some 1024, some 48, some 100000, some 30, false, true⟩
    , ⟨some 1024, some 5000, some 1, some 0, true, true⟩
    , ⟨some 1024, some 48, some 1, some 0, true, true⟩
    , ⟨some 1024, some 48, some 100000, some 0, true, true⟩
    , ⟨some 1024, some 48, some 100000, some 30, true, true⟩ ]
  model := options

structure SelectionRequest where
  /-- The `pages` option; absent reads every page. -/
  ranges : Option (List PageRange)
  start : Nat
  total : Nat
  deriving Repr, Lean.ToJson

/-- Whether the selection is accepted and, when it is, the page read next. -/
structure Selection where
  admitted : Bool
  next : Option Nat
  deriving Repr, Lean.ToJson

def select (request : SelectionRequest) : Selection :=
  match request.ranges with
  | none => ⟨true, nextSelected none request.start request.total⟩
  | some ranges =>
      if selectionAdmitted ranges then
        ⟨true, nextSelected (some ranges) request.start request.total⟩
      else ⟨false, none⟩

@[conformance_family]
def pageSelection : Family SelectionRequest Selection where
  inputs :=
    [ ⟨none, 1, 10⟩, ⟨none, 10, 10⟩, ⟨none, 11, 10⟩, ⟨none, 1, 0⟩, ⟨none, 0, 10⟩
    , ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 1, 10⟩, ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 3, 10⟩
    , ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 4, 10⟩, ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 7, 10⟩
    , ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 8, 10⟩, ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 4, 6⟩
    , ⟨some [⟨1, 3⟩, ⟨7, 7⟩], 0, 10⟩
    , ⟨some [⟨7, 7⟩, ⟨1, 3⟩], 1, 10⟩, ⟨some [⟨7, 7⟩, ⟨1, 3⟩], 4, 10⟩
    , ⟨some [⟨5, 9⟩, ⟨2, 6⟩, ⟨6, 6⟩], 1, 20⟩, ⟨some [⟨5, 9⟩, ⟨2, 6⟩, ⟨6, 6⟩], 7, 20⟩
    , ⟨some [⟨5, 9⟩, ⟨2, 6⟩, ⟨6, 6⟩], 10, 20⟩, ⟨some [⟨5, 9⟩, ⟨2, 6⟩, ⟨6, 6⟩], 3, 4⟩
    , ⟨some [⟨5, 1000000⟩], 1, 8⟩, ⟨some [⟨5, 1000000⟩], 6, 8⟩
    , ⟨some [⟨5, 1000000⟩], 9, 8⟩, ⟨some [⟨5, 1000000⟩], 1, 4⟩
    , ⟨some [⟨1000000, 1000000⟩], 1, 1000000⟩, ⟨some [⟨1000000, 1000000⟩], 1, 999999⟩
    , ⟨some [⟨3, 3⟩, ⟨3, 3⟩], 1, 3⟩, ⟨some [⟨12, 15⟩], 1, 10⟩
    , ⟨some [], 1, 10⟩
    , ⟨some [⟨0, 3⟩], 1, 10⟩, ⟨some [⟨3, 1⟩], 1, 10⟩
    , ⟨some [⟨1, 1000001⟩], 1, 10⟩, ⟨some [⟨1000001, 1000001⟩], 1, 10⟩
    , ⟨some [⟨1, 3⟩, ⟨0, 0⟩], 1, 10⟩, ⟨some [⟨2, 2⟩, ⟨9, 4⟩, ⟨1, 1⟩], 1, 10⟩
    , ⟨some (List.replicate 1000 ⟨2, 4⟩), 1, 10⟩
    , ⟨some (List.replicate 1001 ⟨2, 4⟩), 1, 10⟩ ]
  model := select

structure RangesRequest where
  /-- Pages, slides, sheets or sections in the file. -/
  count : Nat
  /-- Units per range asked for. -/
  per : Nat
  deriving Repr, Lean.ToJson

@[conformance_family]
def planChunks : Family RangesRequest (List PageRange) where
  inputs :=
    [ ⟨0, 20⟩, ⟨1, 20⟩, ⟨19, 20⟩, ⟨20, 20⟩, ⟨21, 20⟩, ⟨40, 20⟩, ⟨41, 20⟩
    , ⟨1280, 20⟩, ⟨1281, 20⟩, ⟨1344, 20⟩, ⟨1345, 20⟩, ⟨5000, 20⟩, ⟨100000, 20⟩
    , ⟨5, 1⟩, ⟨64, 1⟩, ⟨65, 1⟩, ⟨128, 1⟩, ⟨129, 1⟩
    , ⟨3, 0⟩, ⟨200, 0⟩, ⟨7, 7⟩, ⟨7, 100⟩, ⟨1000000, 20⟩ ]
  model := fun request => planRanges request.count request.per

structure ChargeRequest where
  cap : Nat
  used : Nat
  bytes : Nat
  deriving Repr, Lean.ToJson

@[conformance_family]
def budgetCharge : Family ChargeRequest Charge where
  inputs :=
    [ ⟨4096, 0, 0⟩, ⟨4096, 0, 1⟩, ⟨4096, 0, 4096⟩, ⟨4096, 0, 4097⟩
    , ⟨4096, 4000, 96⟩, ⟨4096, 4000, 97⟩, ⟨4096, 4096, 0⟩, ⟨4096, 4096, 1⟩
    , ⟨3800000, 0, 3800000⟩, ⟨3800000, 1, 3800000⟩, ⟨3800000, 3799998, 2⟩
    , ⟨3800000, 3799999, 2⟩, ⟨0, 0, 0⟩, ⟨0, 0, 1⟩, ⟨1, 1, 0⟩ ]
  model := fun request => chargeBudget request.cap request.used request.bytes

end Conformance.Packs.Ocr
