import Proofs.Conformance.Family

/-! The decisions of the `image_tools` plugin (`packs/core/image_tools`) that
need no pixels: which sizes an image may have, the size a fit, a fill or a
view resamples to, which steps a chain may hold and in what order, which
format a name means, and whether a save may put a file where one already is.

Sizes are naturals; the plugin holds them in `u32` and multiplies in `u64` or
`u128`, which no admitted size overflows. `fitDims` and `fillDims` take a
source of at least one pixel on each side, as every decoded image has. -/

namespace Packs.ImageTools

open Lean (ToJson)

/-- Most pixels one decoded or created image may hold (`model::MAX_PIXELS`). -/
def maxPixels : Nat := 50000000

/-- Longest side of any decoded or created image (`model::MAX_SIDE`). -/
def maxSide : Nat := 32768

/-- Most steps one chain may hold (`input::MAX_STEPS`). -/
def maxSteps : Nat := 16

structure Size where
  width : Nat
  height : Nat
  deriving DecidableEq, Repr, ToJson

/-! ## Size admission -/

/-- Whether an image of `width` x `height` pixels may be decoded or created
(`model::check_size`). -/
def sizeAdmitted (width height : Nat) : Bool :=
  decide (1 ≤ width) && decide (1 ≤ height) && decide (width ≤ maxSide)
    && decide (height ≤ maxSide) && decide (width * height ≤ maxPixels)

/-- An admitted size has pixels and is inside both caps. -/
theorem sizeAdmitted_bounds (width height : Nat) (admitted : sizeAdmitted width height = true) :
    1 ≤ width ∧ 1 ≤ height ∧ width ≤ maxSide ∧ height ≤ maxSide
      ∧ width * height ≤ maxPixels := by
  simpa [sizeAdmitted, and_assoc] using admitted

/-! ## Fit, fill and view sizes -/

/-- `a * b / c`, rounded half up (`geom::mul_div`). -/
def mulDiv (a b c : Nat) : Nat := (a * b + c / 2) / c

/-- The largest size with the source's aspect ratio inside the box; either
bound may be absent (`geom::fit_dims`). -/
def fitDims (sourceWidth sourceHeight : Nat) : Option Nat → Option Nat → Size
  | some boxWidth, some boxHeight =>
      if boxWidth * sourceHeight ≤ boxHeight * sourceWidth then
        ⟨boxWidth, max 1 (min (mulDiv sourceHeight boxWidth sourceWidth) boxHeight)⟩
      else
        ⟨max 1 (min (mulDiv sourceWidth boxHeight sourceHeight) boxWidth), boxHeight⟩
  | some boxWidth, none => ⟨boxWidth, max 1 (mulDiv sourceHeight boxWidth sourceWidth)⟩
  | none, some boxHeight => ⟨max 1 (mulDiv sourceWidth boxHeight sourceHeight), boxHeight⟩
  | none, none => ⟨sourceWidth, sourceHeight⟩

/-- A fit into a box never leaves the box and never loses a side. -/
theorem fitDims_within_box (sourceWidth sourceHeight boxWidth boxHeight : Nat)
    (wide : 1 ≤ boxWidth) (tall : 1 ≤ boxHeight) :
    let fitted := fitDims sourceWidth sourceHeight (some boxWidth) (some boxHeight)
    1 ≤ fitted.width ∧ fitted.width ≤ boxWidth ∧ 1 ≤ fitted.height ∧ fitted.height ≤ boxHeight := by
  simp only [fitDims]
  split <;> simp only <;> omega

/-- The size an image is scaled to so it covers the box (`geom::fill_dims`);
the centred box is then cut out of it. -/
def fillDims (sourceWidth sourceHeight boxWidth boxHeight : Nat) : Size :=
  if boxHeight * sourceWidth ≤ boxWidth * sourceHeight then
    ⟨boxWidth, max (mulDiv sourceHeight boxWidth sourceWidth) boxHeight⟩
  else
    ⟨max (mulDiv sourceWidth boxHeight sourceHeight) boxWidth, boxHeight⟩

/-- A fill covers the box, so the centred window lies inside it. -/
theorem fillDims_covers_box (sourceWidth sourceHeight boxWidth boxHeight : Nat) :
    let cover := fillDims sourceWidth sourceHeight boxWidth boxHeight
    boxWidth ≤ cover.width ∧ boxHeight ≤ cover.height := by
  simp only [fillDims]
  split <;> simp only <;> omega

/-- The size a view of `side` pixels shrinks an image to; an image already
inside the square keeps its size (`decode::view_target`). -/
def viewTarget (width height side : Nat) : Size :=
  if width ≤ side ∧ height ≤ side then ⟨width, height⟩
  else fitDims width height (some side) (some side)

/-- No view is larger than the side it was asked for. -/
theorem viewTarget_within_side (width height side : Nat) (positive : 1 ≤ side) :
    (viewTarget width height side).width ≤ side
      ∧ (viewTarget width height side).height ≤ side := by
  unfold viewTarget
  split
  · rename_i inside
    exact inside
  · have fitted := fitDims_within_box width height side side positive positive
    exact ⟨fitted.2.1, fitted.2.2.2⟩

/-- A view never enlarges: an image inside the square is returned as it is. -/
theorem viewTarget_keeps_small (width height side : Nat)
    (inside : width ≤ side ∧ height ≤ side) :
    viewTarget width height side = ⟨width, height⟩ := by
  simp [viewTarget, inside]

/-! ## The resize plan -/

inductive ResizeMode where
  | fit
  | fill
  | exact
  deriving DecidableEq, Repr, ToJson

inductive PlanKind where
  /-- The image is already inside the box and stays as it is. -/
  | unchanged
  /-- The image is resampled to the plan's size. -/
  | resample
  /-- The request is refused with one sentence. -/
  | refused
  deriving DecidableEq, Repr, ToJson

structure ResizeRequest where
  mode : ResizeMode
  sourceWidth : Nat
  sourceHeight : Nat
  width : Option Nat
  height : Option Nat
  upscale : Bool
  deriving Repr, ToJson

/-- What a resize does; the size is the one resampled to, and zero otherwise. -/
structure ResizePlan where
  kind : PlanKind
  width : Nat
  height : Nat
  deriving DecidableEq, Repr, ToJson

def ResizePlan.refuse : ResizePlan := ⟨.refused, 0, 0⟩

/-- Resample to `size` when it is admitted. -/
def admitResample (size : Size) : ResizePlan :=
  if sizeAdmitted size.width size.height then ⟨.resample, size.width, size.height⟩
  else .refuse

/-- Whether a source side is inside an optional bound. -/
def insideBound (side : Nat) : Option Nat → Bool
  | none => true
  | some bound => decide (side ≤ bound)

/-- The size to resample to, or why not (`resize::plan`). -/
def resizePlan (request : ResizeRequest) : ResizePlan :=
  if request.width = some 0 ∨ request.height = some 0 then .refuse
  else match request.mode, request.width, request.height with
    | .fit, none, none => .refuse
    | .fit, width, height =>
        if insideBound request.sourceWidth width && insideBound request.sourceHeight height
            && !request.upscale then
          ⟨.unchanged, 0, 0⟩
        else admitResample (fitDims request.sourceWidth request.sourceHeight width height)
    | .exact, some width, some height => admitResample ⟨width, height⟩
    | .fill, some width, some height =>
        if sizeAdmitted width height then
          admitResample (fillDims request.sourceWidth request.sourceHeight width height)
        else .refuse
    | _, _, _ => .refuse

theorem admitResample_admitted (size : Size) (resampled : (admitResample size).kind = .resample) :
    sizeAdmitted (admitResample size).width (admitResample size).height = true := by
  unfold admitResample at resampled ⊢
  split
  · assumption
  · rename_i refused
    simp [refused, ResizePlan.refuse] at resampled

/-- A resize is refused, leaves the image alone, or resamples to a size that
passed admission. -/
theorem resizePlan_shape (request : ResizeRequest) :
    resizePlan request = .refuse ∨ resizePlan request = ⟨.unchanged, 0, 0⟩
      ∨ ∃ size, resizePlan request = admitResample size := by
  unfold resizePlan
  split
  · exact .inl rfl
  · split
    · exact .inl rfl
    · split
      · exact .inr (.inl rfl)
      · exact .inr (.inr ⟨_, rfl⟩)
    · exact .inr (.inr ⟨_, rfl⟩)
    · split
      · exact .inr (.inr ⟨_, rfl⟩)
      · exact .inl rfl
    · exact .inl rfl

/-- Whatever the request, no image is resampled to a size over the caps: a
resize cannot be used to allocate more than `maxPixels`. -/
theorem resizePlan_resample_admitted (request : ResizeRequest)
    (resampled : (resizePlan request).kind = .resample) :
    sizeAdmitted (resizePlan request).width (resizePlan request).height = true := by
  rcases resizePlan_shape request with refused | unchanged | ⟨size, admitted⟩
  · rw [refused] at resampled
    cases resampled
  · rw [unchanged] at resampled
    cases resampled
  · rw [admitted] at resampled ⊢
    exact admitResample_admitted size resampled

/-- A fit that may not enlarge leaves an image inside its box alone. -/
theorem resizePlan_fit_never_enlarges (sourceWidth sourceHeight boxWidth boxHeight : Nat)
    (wide : 1 ≤ boxWidth) (tall : 1 ≤ boxHeight)
    (inside : sourceWidth ≤ boxWidth ∧ sourceHeight ≤ boxHeight) :
    (resizePlan ⟨.fit, sourceWidth, sourceHeight, some boxWidth, some boxHeight, false⟩).kind
      = .unchanged := by
  have widthNonzero : boxWidth ≠ 0 := by omega
  have heightNonzero : boxHeight ≠ 0 := by omega
  simp [resizePlan, insideBound, inside, widthNonzero, heightNonzero]

/-! ## The steps of a chain -/

/-- The operations, by the names a request uses (`input::Op`). -/
inductive Op where
  | info
  | view
  | resize
  | crop
  | rotate
  | flip
  | autoOrient
  | convert
  | stripMetadata
  | tile
  | montage
  | annotate
  | diff
  | palette
  | decodeCodes
  | hash
  deriving DecidableEq, Repr, ToJson

inductive Role where
  /-- Ends the chain by producing the output image itself. -/
  | terminal
  /-- Changes the picture or its encoding, so the chain ends by writing an image. -/
  | transform
  /-- Reports facts about the picture and leaves it as it is. -/
  | analysis
  deriving DecidableEq, Repr, ToJson

/-- What a step does to the chain (`input::Op::terminal`, `input::Op::transforms`). -/
@[conformance_function]
def opRole : Op → Role
  | .view | .tile | .diff | .montage => .terminal
  | .resize | .crop | .rotate | .flip | .autoOrient | .convert | .stripMetadata
  | .annotate => .transform
  | .info | .palette | .decodeCodes | .hash => .analysis

def terminal (op : Op) : Bool := opRole op == .terminal

/-- Whether a chain holding this step ends by writing an image. -/
def emits (op : Op) : Bool := opRole op != .analysis

structure Chain where
  ops : List Op
  /-- Whether the request asks for the result to be written to a file. -/
  save : Bool
  deriving Repr, ToJson

inductive ChainVerdict where
  | admitted
  /-- No step, or more than `maxSteps`. -/
  | stepCount
  /-- A step that produces the final image is followed by another. -/
  | terminalNotLast
  /-- A montage, which takes all the images itself, is chained after other steps. -/
  | montageChained
  /-- A file is to be written but no step produces an image. -/
  | nothingToWrite
  deriving DecidableEq, Repr, ToJson

/-- Whether a chain of steps is run (`input::Input::plan`, `input::Plan::validate`). -/
def chainVerdict (chain : Chain) : ChainVerdict :=
  if chain.ops.length = 0 ∨ maxSteps < chain.ops.length then .stepCount
  else if chain.ops.dropLast.any terminal then .terminalNotLast
  else if chain.ops.getLast? = some .montage ∧ chain.ops.length ≠ 1 then .montageChained
  else if chain.save = true ∧ chain.ops.any emits = false then .nothingToWrite
  else .admitted

/-- An admitted chain holds between one and `maxSteps` steps: one request
cannot queue unbounded work. -/
theorem chainVerdict_admitted_bounded (chain : Chain)
    (admitted : chainVerdict chain = .admitted) :
    1 ≤ chain.ops.length ∧ chain.ops.length ≤ maxSteps := by
  unfold chainVerdict at admitted
  split at admitted
  · cases admitted
  · omega

/-- In an admitted chain only the last step produces the final image. -/
theorem chainVerdict_admitted_terminal_last (chain : Chain)
    (admitted : chainVerdict chain = .admitted) :
    chain.ops.dropLast.any terminal = false := by
  unfold chainVerdict at admitted
  split at admitted
  · cases admitted
  · split at admitted
    · cases admitted
    · rename_i none
      simpa using none

/-- An admitted chain that writes a file produces an image to write. -/
theorem chainVerdict_admitted_save_emits (chain : Chain)
    (admitted : chainVerdict chain = .admitted) (saves : chain.save = true) :
    chain.ops.any emits = true := by
  unfold chainVerdict at admitted
  split at admitted
  · cases admitted
  · split at admitted
    · cases admitted
    · split at admitted
      · cases admitted
      · split at admitted
        · cases admitted
        · rename_i writes
          cases produced : chain.ops.any emits
          · exact absurd ⟨saves, produced⟩ writes
          · rfl

/-- An admitted montage is the whole chain. -/
theorem chainVerdict_admitted_montage_alone (chain : Chain)
    (admitted : chainVerdict chain = .admitted)
    (last : chain.ops.getLast? = some .montage) : chain.ops.length = 1 := by
  unfold chainVerdict at admitted
  split at admitted
  · cases admitted
  · split at admitted
    · cases admitted
    · split at admitted
      · cases admitted
      · rename_i alone
        cases Nat.decEq chain.ops.length 1 with
        | isTrue one => exact one
        | isFalse more => exact absurd ⟨last, more⟩ alone

/-! ## Formats -/

inductive Format where
  | png
  | jpeg
  | gif
  | bmp
  | tiff
  | webp
  deriving DecidableEq, Repr, ToJson

/-- The name used in every result (`model::Format::name`). -/
def Format.name : Format → String
  | .png => "png"
  | .jpeg => "jpeg"
  | .gif => "gif"
  | .bmp => "bmp"
  | .tiff => "tiff"
  | .webp => "webp"

/-- The format a lower-case name or alias means. -/
def formatOfLower (name : String) : Option Format :=
  if name = "png" then some .png
  else if name = "jpeg" ∨ name = "jpg" then some .jpeg
  else if name = "gif" then some .gif
  else if name = "bmp" then some .bmp
  else if name = "tiff" ∨ name = "tif" then some .tiff
  else if name = "webp" then some .webp
  else none

/-- The format a name means, in any case (`model::Format::parse`). -/
def parseFormat (name : String) : Option Format :=
  formatOfLower name.toLower

/-- Every format is reached by the name results print it with, so a result's
format can always be given back as `output.format`. -/
theorem formatOfLower_name (format : Format) : formatOfLower format.name = some format := by
  cases format <;> decide

/-! ## Saving -/

inductive SaveOutcome where
  /-- The file did not exist and now holds the result. -/
  | created
  /-- The file existed and now holds the result. -/
  | replaced
  /-- The file existed and is as it was. -/
  | refused
  deriving DecidableEq, Repr, ToJson

/-- What a save does to its target (`src::write_file`). -/
@[conformance_function]
def saveOutcome (present overwrite : Bool) : SaveOutcome :=
  if !present then .created
  else if overwrite then .replaced
  else .refused

/-- A file is replaced only when the request sets `overwrite`. -/
theorem saveOutcome_replaced_only_with_overwrite (present overwrite : Bool)
    (replaced : saveOutcome present overwrite = .replaced) : overwrite = true := by
  revert replaced
  cases present <;> cases overwrite <;> decide

/-- Without `overwrite` an existing file is never touched. -/
theorem saveOutcome_keeps_existing (present : Bool) (existing : present = true) :
    saveOutcome present false = .refused := by
  subst existing
  rfl

end Packs.ImageTools

/-! ## Families over the unbounded domains

Sizes, chains and names are not finite, so their inputs are chosen by hand:
both sides of every cap and rounding boundary, and each refusal. -/

namespace Conformance.Packs.ImageTools

open _root_.Packs.ImageTools

@[conformance_family]
def sizeAdmission : Family Size Bool where
  inputs :=
    [ ⟨1, 1⟩, ⟨0, 10⟩, ⟨10, 0⟩, ⟨0, 0⟩
    , ⟨32768, 1⟩, ⟨32769, 1⟩, ⟨1, 32768⟩, ⟨1, 32769⟩
    , ⟨10000, 5000⟩, ⟨10000, 5001⟩, ⟨5001, 10000⟩
    , ⟨7071, 7071⟩, ⟨7072, 7071⟩, ⟨7072, 7072⟩
    , ⟨32768, 1525⟩, ⟨32768, 1526⟩, ⟨32768, 32768⟩
    , ⟨4294967295, 4294967295⟩, ⟨65536, 65536⟩ ]
  model := fun size => sizeAdmitted size.width size.height

structure FitRequest where
  sourceWidth : Nat
  sourceHeight : Nat
  width : Option Nat
  height : Option Nat
  deriving Repr, Lean.ToJson

@[conformance_family]
def fitSize : Family FitRequest Size where
  inputs :=
    [ ⟨400, 200, some 100, some 100⟩, ⟨200, 400, some 100, some 100⟩
    , ⟨400, 200, some 100, none⟩, ⟨400, 200, none, some 100⟩
    , ⟨400, 200, none, none⟩
    , ⟨3, 2, some 2, some 2⟩, ⟨2, 3, some 2, some 2⟩
    , ⟨3, 1, some 2, some 2⟩, ⟨1000, 1, some 10, some 10⟩, ⟨1, 1000, some 10, some 10⟩
    , ⟨1000, 1, some 10, none⟩, ⟨1, 1000, none, some 10⟩
    , ⟨100, 100, some 7, some 9⟩, ⟨100, 100, some 9, some 7⟩
    , ⟨7, 5, some 3, some 3⟩, ⟨5, 7, some 3, some 3⟩, ⟨5, 3, some 2, none⟩
    , ⟨10, 10, some 100, some 50⟩, ⟨10, 20, some 100, some 100⟩
    , ⟨32768, 1525, some 8000, some 8000⟩, ⟨1525, 32768, some 8000, some 8000⟩
    , ⟨4294967295, 4294967295, some 4294967295, some 1⟩
    , ⟨4294967295, 1, some 4294967295, some 4294967295⟩
    , ⟨1920, 1080, some 1568, some 1568⟩, ⟨1080, 1920, some 1568, some 1568⟩
    , ⟨1, 1, some 1, some 1⟩ ]
  model := fun request =>
    fitDims request.sourceWidth request.sourceHeight request.width request.height

structure ViewRequest where
  width : Nat
  height : Nat
  side : Nat
  deriving Repr, Lean.ToJson

@[conformance_family]
def viewSize : Family ViewRequest Size where
  inputs :=
    [ ⟨100, 50, 100⟩, ⟨101, 50, 100⟩, ⟨50, 101, 100⟩, ⟨100, 100, 100⟩
    , ⟨1920, 1080, 1568⟩, ⟨1080, 1920, 1568⟩, ⟨1568, 1568, 1568⟩, ⟨1569, 1, 1568⟩
    , ⟨10000, 5000, 8000⟩, ⟨32768, 1525, 8192⟩, ⟨32768, 1, 16⟩, ⟨1, 32768, 16⟩
    , ⟨17, 17, 16⟩, ⟨16, 16, 16⟩, ⟨1, 1, 16⟩ ]
  model := fun request => viewTarget request.width request.height request.side

@[conformance_family]
def resizePlanning : Family ResizeRequest ResizePlan where
  inputs :=
    [ ⟨.fit, 400, 200, some 100, some 100, false⟩
    , ⟨.fit, 400, 200, some 100, none, false⟩
    , ⟨.fit, 400, 200, none, some 100, false⟩
    , ⟨.fit, 400, 200, none, none, false⟩
    , ⟨.fit, 400, 200, none, none, true⟩
    , ⟨.fit, 400, 200, some 0, some 100, false⟩
    , ⟨.fit, 400, 200, some 100, some 0, true⟩
    , ⟨.fit, 400, 200, some 400, some 200, false⟩
    , ⟨.fit, 400, 200, some 399, some 200, false⟩
    , ⟨.fit, 400, 200, some 400, some 199, false⟩
    , ⟨.fit, 40, 20, some 400, some 400, false⟩
    , ⟨.fit, 40, 20, some 400, some 400, true⟩
    , ⟨.fit, 40, 20, some 400, none, true⟩
    , ⟨.fit, 40, 20, none, some 400, true⟩
    , ⟨.fit, 40, 20, some 32768, none, true⟩
    , ⟨.fit, 40, 20, some 32769, none, true⟩
    , ⟨.fit, 20, 40, some 32768, none, true⟩
    , ⟨.fit, 100, 100, some 7071, some 7071, true⟩
    , ⟨.fit, 100, 100, some 7072, some 7072, true⟩
    , ⟨.fit, 1, 1000, some 10, none, false⟩
    , ⟨.exact, 400, 200, some 30, some 70, false⟩
    , ⟨.exact, 400, 200, some 30, none, false⟩
    , ⟨.exact, 400, 200, none, some 70, false⟩
    , ⟨.exact, 400, 200, none, none, false⟩
    , ⟨.exact, 400, 200, some 0, some 70, false⟩
    , ⟨.exact, 4, 4, some 10000, some 5000, false⟩
    , ⟨.exact, 4, 4, some 10000, some 5001, false⟩
    , ⟨.exact, 4, 4, some 32769, some 1, false⟩
    , ⟨.exact, 400, 200, some 400, some 200, false⟩
    , ⟨.fill, 400, 200, some 100, some 100, false⟩
    , ⟨.fill, 200, 400, some 100, some 100, false⟩
    , ⟨.fill, 400, 200, some 100, none, false⟩
    , ⟨.fill, 400, 200, none, some 100, false⟩
    , ⟨.fill, 400, 200, some 100, some 0, false⟩
    , ⟨.fill, 3, 2, some 2, some 2, false⟩
    , ⟨.fill, 100, 100, some 7, some 9, true⟩
    , ⟨.fill, 1000, 1, some 5000, some 5000, false⟩
    , ⟨.fill, 1000, 1, some 100, some 100, false⟩
    , ⟨.fill, 1, 1000, some 100, some 100, false⟩
    , ⟨.fill, 4, 4, some 10000, some 5001, false⟩
    , ⟨.fill, 16, 9, some 7000, some 7000, false⟩
    , ⟨.fill, 16, 9, some 5000, some 5000, false⟩ ]
  model := resizePlan

@[conformance_family]
def chainAdmission : Family Chain ChainVerdict where
  inputs :=
    [ ⟨[], false⟩, ⟨[], true⟩
    , ⟨[.info], false⟩, ⟨[.info], true⟩
    , ⟨[.hash, .palette, .decodeCodes], true⟩, ⟨[.hash, .palette, .decodeCodes], false⟩
    , ⟨[.view], false⟩, ⟨[.view], true⟩
    , ⟨[.resize], true⟩, ⟨[.resize, .view], true⟩
    , ⟨[.view, .resize], false⟩, ⟨[.tile, .hash], false⟩, ⟨[.diff, .view], true⟩
    , ⟨[.view, .view], false⟩
    , ⟨[.montage], false⟩, ⟨[.montage], true⟩
    , ⟨[.resize, .montage], false⟩, ⟨[.montage, .resize], false⟩
    , ⟨[.montage, .montage], false⟩, ⟨[.info, .montage], true⟩
    , ⟨[.autoOrient, .crop, .rotate, .flip, .convert, .stripMetadata, .annotate, .tile], true⟩
    , ⟨[.crop, .hash, .rotate, .hash, .resize], false⟩
    , ⟨[.info, .hash, .diff], true⟩
    , ⟨List.replicate 16 .rotate, false⟩, ⟨List.replicate 17 .rotate, false⟩
    , ⟨List.replicate 15 .flip ++ [.view], true⟩, ⟨List.replicate 16 .flip ++ [.view], true⟩
    , ⟨List.replicate 16 .hash, true⟩, ⟨List.replicate 17 .view, true⟩
    , ⟨.view :: List.replicate 15 .info, false⟩ ]
  model := chainVerdict

@[conformance_family]
def formatName : Family String (Option Format) where
  inputs :=
    [ "png", "jpeg", "jpg", "gif", "bmp", "tiff", "tif", "webp"
    , "PNG", "Jpg", "JPEG", "TIF", "WebP", "gIf", "BMP"
    , "", " png", "png ", "heic", "avif", "svg", "jpe", "jpeg2000", ".png", "image/png" ]
  model := parseFormat

end Conformance.Packs.ImageTools
