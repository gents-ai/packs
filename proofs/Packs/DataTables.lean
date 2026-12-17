import Proofs.Conformance.Family

/-! The decisions of the `data_tables` plugin (`packs/core/data_tables`): which
mode a call runs in, whether a saved result may take its output name, which
limits a call may set, and where a page of a result ends and the next begins.

Each function here is the model of one production function of the plugin
(`plugins/data_tables/source`), named in its comment. The plugin's `cargo test`
replays every case the contract program emits for them against those
functions (`source/conformance_tests.rs`). -/

namespace Packs.DataTables

open Conformance

/-! ## Mode -/

/-- The `mode` field of a call. -/
inductive Requested where
  | absent
  | tables
  | describe
  | query
  deriving DecidableEq, Repr, Lean.ToJson

/-- What a call does, or `refused` when its fields contradict each other. -/
inductive Mode where
  | tables
  | describe
  | query
  | export
  | refused
  deriving DecidableEq, Repr, Lean.ToJson

/-- `input::select_mode`. A call with an output name saves the result of its
SQL; without one it does what `mode` says, and with no `mode` it queries when
there is SQL and lists the tables otherwise. -/
@[conformance_function]
def selectMode (requested : Requested) (hasSql hasOutput : Bool) : Mode :=
  match requested, hasOutput with
  | .absent, true => .export
  | .query, true => .export
  | .tables, true => .refused
  | .describe, true => .refused
  | .tables, false => .tables
  | .describe, false => .describe
  | .query, false => .query
  | .absent, false => if hasSql then .query else .tables

/-- Only a call that names an output writes. -/
theorem export_needs_output (requested : Requested) (hasSql hasOutput : Bool)
    (h : selectMode requested hasSql hasOutput = .export) : hasOutput = true := by
  revert h
  cases requested <;> cases hasSql <;> cases hasOutput <;> decide

/-- A call that names an output (which is what makes the host grant writing)
never silently only reads: it saves, or it is refused. -/
theorem output_saves_or_is_refused (requested : Requested) (hasSql : Bool) :
    selectMode requested hasSql true = .export ∨
      selectMode requested hasSql true = .refused := by
  cases requested <;> cases hasSql <;> decide

/-- Without an output name a call is never refused for its mode. -/
theorem reading_is_never_refused (requested : Requested) (hasSql : Bool) :
    selectMode requested hasSql false ≠ .refused := by
  cases requested <;> cases hasSql <;> decide

/-! ## Saving -/

/-- Whether a save may start. -/
inductive Gate where
  | proceed
  | refuseExists
  deriving DecidableEq, Repr, Lean.ToJson

/-- `export::write_gate`, asked before anything is written. -/
@[conformance_function]
def writeGate (targetExists overwrite : Bool) : Gate :=
  if targetExists && !overwrite then .refuseExists else .proceed

/-- How the finished temporary file becomes the output. -/
inductive Publish where
  /-- A rename, which replaces a file of that name. -/
  | replace
  /-- A hard link, which the file system refuses while the name is taken. -/
  | linkIfFree
  deriving DecidableEq, Repr, Lean.ToJson

/-- `export::publish_method`. -/
@[conformance_function]
def publishMethod (overwrite : Bool) : Publish :=
  if overwrite then .replace else .linkIfFree

/-- How a save ends. -/
inductive Saved where
  | refusedBeforeWriting
  | refusedAtPublish
  | created
  | replaced
  deriving DecidableEq, Repr, Lean.ToJson

/-- A whole save: `export::write_gate`, then `export::publish` of the
temporary file. The output name may be taken or freed by someone else while
the result is written, so it is looked at twice. -/
@[conformance_function]
def save (overwrite existsAtCheck existsAtPublish : Bool) : Saved :=
  match writeGate existsAtCheck overwrite with
  | .refuseExists => .refusedBeforeWriting
  | .proceed =>
    match publishMethod overwrite, existsAtPublish with
    | .linkIfFree, true => .refusedAtPublish
    | .linkIfFree, false => .created
    | .replace, true => .replaced
    | .replace, false => .created

/-- The gate lets a save start over an existing file only with `overwrite`. -/
theorem gate_refuses_existing (targetExists : Bool)
    (h : writeGate targetExists false = .proceed) : targetExists = false := by
  revert h
  cases targetExists <;> decide

/-- Without `overwrite` an existing file is never replaced, whenever it
appeared. -/
theorem never_replaces_without_overwrite (existsAtCheck existsAtPublish : Bool) :
    save false existsAtCheck existsAtPublish ≠ .replaced := by
  cases existsAtCheck <;> cases existsAtPublish <;> decide

/-- A file is replaced only when the caller set `overwrite` and it existed. -/
theorem replaced_was_asked_for (overwrite existsAtCheck existsAtPublish : Bool)
    (h : save overwrite existsAtCheck existsAtPublish = .replaced) :
    overwrite = true ∧ existsAtPublish = true := by
  revert h
  cases overwrite <;> cases existsAtCheck <;> cases existsAtPublish <;> decide

/-- A save reports a new file only when the name was free. -/
theorem created_was_free (overwrite existsAtCheck existsAtPublish : Bool)
    (h : save overwrite existsAtCheck existsAtPublish = .created) :
    existsAtPublish = false := by
  revert h
  cases overwrite <;> cases existsAtCheck <;> cases existsAtPublish <;> decide

/-! ## Limits -/

/-- A limit a call may set. -/
inductive Limit where
  | maxRows
  | maxBytes
  | markdownRows
  | sampleRows
  deriving DecidableEq, Repr, Lean.ToJson

/-- `input::Limit::bounds`: the least and the most a limit may be. -/
def Limit.least : Limit → Nat
  | .maxRows => 1
  | .maxBytes => 4096
  | .markdownRows => 0
  | .sampleRows => 1

def Limit.most : Limit → Nat
  | .maxRows => 100000
  | .maxBytes => 3000000
  | .markdownRows => 1000
  | .sampleRows => 10000000

/-- What a limit is when the call does not set it. -/
def Limit.default : Limit → Nat
  | .maxRows => 200
  | .maxBytes => 1000000
  | .markdownRows => 50
  | .sampleRows => 100000

/-- `input::Limit::resolve`: the value in force, or `none` when the call is
refused. A value out of range is refused, never clamped, so a caller is never
answered with a limit it did not ask for. -/
def resolveLimit (limit : Limit) (given : Option Nat) : Option Nat :=
  match given with
  | none => some limit.default
  | some value => if limit.least ≤ value ∧ value ≤ limit.most then some value else none

/-- Whatever a call sets, the limit in force is within its bounds. -/
theorem resolved_within_bounds (limit : Limit) (given : Option Nat) (value : Nat)
    (h : resolveLimit limit given = some value) :
    limit.least ≤ value ∧ value ≤ limit.most := by
  cases given with
  | none =>
    simp only [resolveLimit, Option.some.injEq] at h
    subst h
    cases limit <;> decide
  | some asked =>
    simp only [resolveLimit] at h
    split at h
    · rename_i within
      simp only [Option.some.injEq] at h
      subst h
      exact within
    · cases h

/-- A value the call sets is used as it is, or the call is refused. -/
theorem resolved_is_given (limit : Limit) (asked value : Nat)
    (h : resolveLimit limit (some asked) = some value) : value = asked := by
  simp only [resolveLimit] at h
  split at h
  · simp only [Option.some.injEq] at h
    exact h.symm
  · cases h

/-- Every page has room for a row: no limit in force is zero rows. -/
theorem max_rows_positive (given : Option Nat) (value : Nat)
    (h : resolveLimit .maxRows given = some value) : 0 < value :=
  (resolved_within_bounds .maxRows given value h).1

structure LimitInput where
  limit : Limit
  given : Option Nat
  deriving Lean.ToJson

/-- Each limit unset, at both bounds, one outside each bound, at its default
and far beyond. -/
@[conformance_family]
def resolveLimitCases : Family LimitInput (Option Nat) where
  inputs := [Limit.maxRows, .maxBytes, .markdownRows, .sampleRows].flatMap fun limit =>
    ⟨limit, none⟩ ::
      ([limit.least - 1, limit.least, limit.least + 1, limit.default, limit.most - 1,
        limit.most, limit.most + 1, 0, 4294967296, 18446744073709551615].map
          fun value => ⟨limit, some value⟩)
  model := fun input => resolveLimit input.limit input.given

/-! ## Paging -/

/-- The cursor a call brought, compared with the request it is used on. -/
inductive Cursor where
  | absent
  /-- Its fingerprint is that of this request over this data. -/
  | current
  | stale
  deriving DecidableEq, Repr, Lean.ToJson

/-- Where a call starts reading. -/
inductive CursorStep where
  /-- From the first row. -/
  | start
  /-- From the row the cursor names. -/
  | resume
  /-- The types of the tables were settled just now, which changes the
  fingerprint: plan again and compare again. -/
  | planAgain
  | refuse
  deriving DecidableEq, Repr, Lean.ToJson

/-- `query::cursor_step`. `settles` is whether the call settles table types at
all, and `settled` whether doing so changed any. -/
@[conformance_function]
def cursorStep (cursor : Cursor) (settles settled : Bool) : CursorStep :=
  match cursor with
  | .absent => .start
  | .current => .resume
  | .stale => if settles && settled then .planAgain else .refuse

/-- A page continues another only on a cursor made for this request over this
data. -/
theorem resume_needs_current_cursor (cursor : Cursor) (settles settled : Bool)
    (h : cursorStep cursor settles settled = .resume) : cursor = .current := by
  revert h
  cases cursor <;> cases settles <;> cases settled <;> decide

/-- A stale cursor never reads rows. -/
theorem stale_cursor_reads_nothing (settles settled : Bool) :
    cursorStep .stale settles settled = .planAgain ∨
      cursorStep .stale settles settled = .refuse := by
  cases settles <;> cases settled <;> decide

/-- `query::page_full`: whether a page that holds `rows` rows of `bytes` bytes
takes no further row. A page with no row is never full for its bytes, so one
row always fits. -/
def pageFull (rows bytes maxRows maxBytes : Nat) : Bool :=
  rows == maxRows || (rows != 0 && decide (maxBytes ≤ bytes))

/-- `query::next_offset`: the rows before the next page, when there is one. -/
def nextOffset (offset rows : Nat) (more : Bool) : Option Nat :=
  if more then some (offset + rows) else none

/-- The page loop of `query::read_page` over the byte sizes of the rows not yet
read: the rows on the page when it ends, and whether rows remain. -/
def fill (maxRows maxBytes : Nat) (rows bytes : Nat) : List Nat → Nat × Bool
  | [] => (rows, false)
  | size :: rest =>
    if pageFull rows bytes maxRows maxBytes then (rows, true)
    else fill maxRows maxBytes (rows + 1) (bytes + size) rest

/-- One page of a result. -/
structure Page where
  rows : Nat
  more : Bool
  next : Option Nat
  deriving DecidableEq, Repr, Lean.ToJson

/-- `query::run_page` on a result whose rows have the byte sizes `sizes`,
after `offset` rows. -/
def readPage (sizes : List Nat) (offset maxRows maxBytes : Nat) : Page :=
  let page := fill maxRows maxBytes 0 0 (sizes.drop offset)
  ⟨page.1, page.2, nextOffset offset page.1 page.2⟩

theorem pageFull_at_limit (rows bytes maxBytes : Nat) :
    pageFull rows bytes rows maxBytes = true := by
  simp [pageFull]

theorem pageFull_empty (maxRows maxBytes : Nat) (room : 0 < maxRows) :
    pageFull 0 0 maxRows maxBytes = false := by
  have : (0 == maxRows) = false := by
    simp only [beq_eq_false_iff_ne, ne_eq]
    omega
  simp [pageFull, this]

theorem fill_ge (maxRows maxBytes : Nat) (sizes : List Nat) :
    ∀ rows bytes, rows ≤ (fill maxRows maxBytes rows bytes sizes).1 := by
  induction sizes with
  | nil => intro rows bytes; simp [fill]
  | cons size rest ih =>
    intro rows bytes
    simp only [fill]
    split
    · exact Nat.le_refl rows
    · exact Nat.le_trans (Nat.le_succ rows) (ih (rows + 1) (bytes + size))

/-- A page never holds more rows than the limit. -/
theorem fill_le (maxRows maxBytes : Nat) (sizes : List Nat) :
    ∀ rows bytes, rows ≤ maxRows → (fill maxRows maxBytes rows bytes sizes).1 ≤ maxRows := by
  induction sizes with
  | nil => intro rows bytes within; simpa [fill] using within
  | cons size rest ih =>
    intro rows bytes within
    simp only [fill]
    split
    · exact within
    · rename_i open_
      apply ih
      have differ : rows ≠ maxRows := by
        intro same
        apply open_
        rw [same]
        exact pageFull_at_limit maxRows bytes maxBytes
      omega

/-- A page takes no row beyond the result. -/
theorem fill_le_length (maxRows maxBytes : Nat) (sizes : List Nat) :
    ∀ rows bytes, (fill maxRows maxBytes rows bytes sizes).1 ≤ rows + sizes.length := by
  induction sizes with
  | nil => intro rows bytes; simp [fill]
  | cons size rest ih =>
    intro rows bytes
    simp only [fill, List.length_cons]
    split
    · omega
    · have := ih (rows + 1) (bytes + size)
      omega

/-- A page that reports no further rows holds every remaining row. -/
theorem fill_all_when_done (maxRows maxBytes : Nat) (sizes : List Nat) :
    ∀ rows bytes, (fill maxRows maxBytes rows bytes sizes).2 = false →
      (fill maxRows maxBytes rows bytes sizes).1 = rows + sizes.length := by
  induction sizes with
  | nil => intro rows bytes _; simp [fill]
  | cons size rest ih =>
    intro rows bytes done
    simp only [fill, List.length_cons] at done ⊢
    split at done
    · cases done
    · rename_i open_
      simp only [open_]
      have := ih (rows + 1) (bytes + size) done
      simp only [Bool.false_eq_true, ↓reduceIte]
      omega

/-- A page over remaining rows holds at least one, whatever its size. -/
theorem fill_takes_a_row (maxRows maxBytes size : Nat) (rest : List Nat) (room : 0 < maxRows) :
    0 < (fill maxRows maxBytes 0 0 (size :: rest)).1 := by
  simp only [fill, pageFull_empty maxRows maxBytes room, Bool.false_eq_true, ↓reduceIte,
    Nat.zero_add]
  exact fill_ge maxRows maxBytes rest 1 size

theorem fill_more_has_rows (maxRows maxBytes : Nat) (sizes : List Nat) (room : 0 < maxRows)
    (more : (fill maxRows maxBytes 0 0 sizes).2 = true) :
    0 < (fill maxRows maxBytes 0 0 sizes).1 := by
  cases sizes with
  | nil => simp [fill] at more
  | cons size rest => exact fill_takes_a_row maxRows maxBytes size rest room

/-- No page is over the row limit. -/
theorem page_within_limit (sizes : List Nat) (offset maxRows maxBytes : Nat) :
    (readPage sizes offset maxRows maxBytes).rows ≤ maxRows :=
  fill_le maxRows maxBytes (sizes.drop offset) 0 0 (Nat.zero_le maxRows)

/-- A page ends inside the result: its rows are rows `offset ..` of it. -/
theorem page_within_result (sizes : List Nat) (offset maxRows maxBytes : Nat)
    (inside : offset ≤ sizes.length) :
    offset + (readPage sizes offset maxRows maxBytes).rows ≤ sizes.length := by
  have := fill_le_length maxRows maxBytes (sizes.drop offset) 0 0
  simp only [List.length_drop] at this
  simp only [readPage]
  omega

/-- The next page starts exactly where this one ended, and strictly later: a
chain of pages repeats no row, skips none, and ends. -/
theorem next_page_advances (sizes : List Nat) (offset maxRows maxBytes next : Nat)
    (room : 0 < maxRows)
    (h : (readPage sizes offset maxRows maxBytes).next = some next) :
    next = offset + (readPage sizes offset maxRows maxBytes).rows ∧ offset < next := by
  simp only [readPage, nextOffset] at h ⊢
  split at h
  · rename_i more
    simp only [Option.some.injEq] at h
    have := fill_more_has_rows maxRows maxBytes (sizes.drop offset) room more
    omega
  · cases h

/-- A page with no next page reaches the end of the result. -/
theorem last_page_reaches_end (sizes : List Nat) (offset maxRows maxBytes : Nat)
    (inside : offset ≤ sizes.length)
    (h : (readPage sizes offset maxRows maxBytes).next = none) :
    offset + (readPage sizes offset maxRows maxBytes).rows = sizes.length := by
  simp only [readPage, nextOffset] at h ⊢
  split at h
  · cases h
  · rename_i done
    have := fill_all_when_done maxRows maxBytes (sizes.drop offset) 0 0
      (by simpa using done)
    simp only [List.length_drop] at this
    omega

structure PageFullInput where
  rows : Nat
  bytes : Nat
  maxRows : Nat
  maxBytes : Nat
  deriving Lean.ToJson

/-- Empty, part-filled and full pages, under and over each limit. -/
@[conformance_family]
def pageFullCases : Family PageFullInput Bool where
  inputs := [0, 1, 2, 199, 200].flatMap fun rows =>
    [0, 4095, 4096, 4097, 3000000].flatMap fun bytes =>
      [1, 2, 200].flatMap fun maxRows =>
        [4096, 1000000].map fun maxBytes => ⟨rows, bytes, maxRows, maxBytes⟩
  model := fun input => pageFull input.rows input.bytes input.maxRows input.maxBytes

structure NextOffsetInput where
  offset : Nat
  rows : Nat
  more : Bool
  deriving Lean.ToJson

@[conformance_family]
def nextOffsetCases : Family NextOffsetInput (Option Nat) where
  inputs := [0, 1, 200, 4294967296].flatMap fun offset =>
    [0, 1, 200, 100000].flatMap fun rows =>
      [false, true].map fun more => ⟨offset, rows, more⟩
  model := fun input => nextOffset input.offset input.rows input.more

structure PageInput where
  sizes : List Nat
  offset : Nat
  maxRows : Nat
  maxBytes : Nat
  deriving Lean.ToJson

/-- Whole pages read by the plugin from a table whose rows have these byte
sizes: results that are empty, end inside a page, end on a page's last row, and
hold a row larger than the byte limit first, in the middle and last; from
every offset up to past the end. -/
@[conformance_family]
def readPageCases : Family PageInput Page where
  inputs :=
    [[], [6], [6, 6, 6], [10, 20, 30, 40], [5000, 6, 6], [6, 5000, 6], [6, 6, 5000],
      [7, 7, 7, 7, 7, 7, 7]].flatMap fun sizes =>
      (List.range (sizes.length + 2)).flatMap fun offset =>
        [1, 2, 3, 200].flatMap fun maxRows =>
          [1, 12, 50, 4096].map fun maxBytes => ⟨sizes, offset, maxRows, maxBytes⟩
  model := fun input => readPage input.sizes input.offset input.maxRows input.maxBytes

end Packs.DataTables
