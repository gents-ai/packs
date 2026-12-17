import Proofs.Conformance.Family

/-! The `charts` plugin of `packs/core/charts` (`plugins/charts/source`): the
image size a request may ask for, how many series and bins it may name, which
file names `save` accepts and when a file is written over, and how a result
too large for its budget is made to fit. -/

namespace Packs.Charts

open Lean Conformance

def minWidth : Nat := 200
def minHeight : Nat := 150
def maxSide : Nat := 4096
def maxPixels : Nat := 16000000
def defaultWidth : Nat := 800
def minScalePercent : Nat := 50
def maxScalePercent : Nat := 400

/-- Pies and donuts are taller by default. -/
def defaultHeight (pie : Bool) : Nat := if pie then 520 else 480

inductive DimensionVerdict where
  | admitted
  | widthOutOfRange
  | heightOutOfRange
  | scaleOutOfRange
  | tooManyPixels
  deriving DecidableEq, Repr, ToJson

/-- A side in device pixels at a scale given in hundredths, rounded half up. -/
def scaled (side scalePercent : Nat) : Nat := (side * scalePercent + 50) / 100

def pixels (width height scalePercent : Nat) : Nat :=
  scaled width scalePercent * scaled height scalePercent

/-- A request's `width`, `height` and `scale` (in hundredths), each optional. -/
structure DimensionInput where
  width : Option Nat
  height : Option Nat
  scalePercent : Option Nat
  pie : Bool
  deriving ToJson

def DimensionInput.resolvedWidth (i : DimensionInput) : Nat := i.width.getD defaultWidth
def DimensionInput.resolvedHeight (i : DimensionInput) : Nat := i.height.getD (defaultHeight i.pie)
def DimensionInput.resolvedScale (i : DimensionInput) : Nat := i.scalePercent.getD 100

/-- `Request::resolve` checks the width, the height, the scale, then the
pixel count of the scaled image. -/
def dimension (i : DimensionInput) : DimensionVerdict :=
  let width := i.resolvedWidth
  let height := i.resolvedHeight
  let scale := i.resolvedScale
  if width < minWidth || maxSide < width then .widthOutOfRange
  else if height < minHeight || maxSide < height then .heightOutOfRange
  else if scale < minScalePercent || maxScalePercent < scale then .scaleOutOfRange
  else if maxPixels < pixels width height scale then .tooManyPixels
  else .admitted

/-- The defaults, each bound and its neighbour, and the pixel limit met and
passed with and without a scale. -/
@[conformance_family]
def dimensions : Family DimensionInput DimensionVerdict where
  inputs :=
    [ ⟨none, none, none, false⟩, ⟨none, none, none, true⟩
    , ⟨some 199, none, none, false⟩, ⟨some 200, none, none, false⟩
    , ⟨some 4096, none, none, false⟩, ⟨some 4097, none, none, false⟩
    , ⟨none, some 149, none, false⟩, ⟨none, some 150, none, true⟩
    , ⟨none, some 4096, none, false⟩, ⟨none, some 4097, none, false⟩
    , ⟨some 199, some 149, some 10, false⟩, ⟨none, some 149, some 10, false⟩
    , ⟨none, none, some 25, false⟩, ⟨none, none, some 50, false⟩
    , ⟨none, none, some 400, false⟩, ⟨none, none, some 425, false⟩
    , ⟨some 4000, some 4000, none, false⟩, ⟨some 4000, some 4001, none, false⟩
    , ⟨some 4096, some 4096, none, false⟩, ⟨some 4096, some 4096, some 50, false⟩
    , ⟨some 2000, some 2000, some 200, false⟩, ⟨some 2001, some 2000, some 200, false⟩
    , ⟨some 1000, some 1000, some 400, false⟩, ⟨some 1001, some 1000, some 400, false⟩
    , ⟨some 201, some 151, some 50, true⟩, ⟨some 1600, some 1000, some 250, false⟩ ]
  model := dimension

/-- Series a chart draws at most. -/
def maxSeries : Nat := 24

/-- Whether a request naming `y` value columns and `line` line columns is
drawn: together they are the series. -/
def seriesAdmitted (y line : Nat) : Bool := decide (y + line ≤ maxSeries)

structure SeriesInput where
  y : Nat
  line : Nat
  deriving ToJson

@[conformance_family]
def seriesLimit : Family SeriesInput Bool where
  inputs := [⟨0, 0⟩, ⟨1, 0⟩, ⟨24, 0⟩, ⟨25, 0⟩, ⟨12, 12⟩, ⟨12, 13⟩, ⟨0, 24⟩, ⟨0, 25⟩, ⟨23, 2⟩]
  model := fun i => seriesAdmitted i.y i.line

/-- Histogram bins at most. -/
def maxBins : Nat := 200

def binsAdmitted (bins : Nat) : Bool := decide (1 ≤ bins) && decide (bins ≤ maxBins)

structure BinsInput where
  bins : Nat
  deriving ToJson

@[conformance_family]
def binsLimit : Family BinsInput Bool where
  inputs := [⟨0⟩, ⟨1⟩, ⟨2⟩, ⟨200⟩, ⟨201⟩, ⟨100000⟩]
  model := fun i => binsAdmitted i.bins

inductive SaveNameVerdict where
  | accepted
  | wrongExtension
  | notRelative
  | leavesFolder
  | tooLong
  deriving DecidableEq, Repr, ToJson

/-- `save_name` on a file name. `extensionOk`: it ends in the format's
extension after at least one character; `rooted`: it starts with `/`, holds a
backslash or NUL, or names a drive; `dotParts`: a part between slashes is
empty, `.` or `..`; `tooLong`: it is over 200 bytes. -/
@[conformance_function]
def saveName (extensionOk rooted dotParts tooLong : Bool) : SaveNameVerdict :=
  if !extensionOk then .wrongExtension
  else if rooted then .notRelative
  else if dotParts then .leavesFolder
  else if tooLong then .tooLong
  else .accepted

inductive SaveWriteVerdict where
  /-- The file holds the new image whole, whatever it held before. -/
  | replaced
  | needsFolder
  | notInside
  | symbolicLink
  | isFolder
  deriving DecidableEq, Repr, ToJson

/-- `save::write` on a name already accepted by `saveName`. `boundIsFolder`:
the bound path is a folder; `rooted`: as in `saveName`; `throughSymlink`: a
part of the name is a symbolic link; `targetIsFolder`: the name is a folder. -/
@[conformance_function]
def saveWrite (boundIsFolder rooted throughSymlink targetIsFolder : Bool) : SaveWriteVerdict :=
  if !boundIsFolder then .needsFolder
  else if rooted then .notInside
  else if throughSymlink then .symbolicLink
  else if targetIsFolder then .isFolder
  else .replaced

/-- What a result is delivered as. -/
inductive Shape where
  | tool
  | record
  deriving DecidableEq, Repr, ToJson

/-- What the caller asked to get back. -/
inductive Output where
  | both
  | svg
  | png
  deriving DecidableEq, Repr, ToJson

inductive FitStep where
  | deliver
  /-- Leave the SVG text out and assemble again. -/
  | dropSvg
  /-- Draw the PNG smaller and assemble again. -/
  | shrinkPng
  /-- Refused: the description alone is over the reply budget. -/
  | failDescription
  /-- Refused: nothing is left to leave out or shrink. -/
  | failDetail
  deriving DecidableEq, Repr, ToJson

/-- One round of `deliver_as`. `withSvg`: the SVG text is still in the result;
`responseOver`: the reply text is over its budget; `totalOver`: the whole
result is over its budget; `canShrink`: there is a PNG and a smaller scale
left to draw it at. -/
@[conformance_function]
def fitStep (shape : Shape) (output : Output) (withSvg responseOver totalOver canShrink : Bool) :
    FitStep :=
  if shape == .tool && responseOver then
    if withSvg && output == .svg then .dropSvg else .failDescription
  else if !totalOver then .deliver
  else if withSvg && output != .png then .dropSvg
  else if canShrink then .shrinkPng
  else .failDetail

/-- Smaller PNGs the budget fallback draws at most. -/
def maxShrinks : Nat := 8

/-- An admitted request is within every size bound. -/
theorem dimension_admitted_within (i : DimensionInput) (admitted : dimension i = .admitted) :
    minWidth ≤ i.resolvedWidth ∧ i.resolvedWidth ≤ maxSide ∧
      minHeight ≤ i.resolvedHeight ∧ i.resolvedHeight ≤ maxSide ∧
      minScalePercent ≤ i.resolvedScale ∧ i.resolvedScale ≤ maxScalePercent ∧
      pixels i.resolvedWidth i.resolvedHeight i.resolvedScale ≤ maxPixels := by
  unfold dimension at admitted
  simp only [Bool.or_eq_true, decide_eq_true_eq] at admitted
  split at admitted
  · cases admitted
  · split at admitted
    · cases admitted
    · split at admitted
      · cases admitted
      · split at admitted
        · cases admitted
        · omega

/-- A request that names no size is admitted. -/
theorem default_dimensions_admitted (pie : Bool) :
    dimension ⟨none, none, none, pie⟩ = .admitted := by
  cases pie <;> decide

theorem seriesAdmitted_within (y line : Nat) (admitted : seriesAdmitted y line = true) :
    y ≤ maxSeries ∧ line ≤ maxSeries ∧ y + line ≤ maxSeries := by
  simp [seriesAdmitted] at admitted
  omega

theorem binsAdmitted_within (bins : Nat) (admitted : binsAdmitted bins = true) :
    1 ≤ bins ∧ bins ≤ maxBins := by
  simpa [binsAdmitted] using admitted

/-- An accepted name has the format's extension, is relative, stays inside
the folder and is short. -/
theorem saveName_accepted (extensionOk rooted dotParts tooLong : Bool)
    (accepted : saveName extensionOk rooted dotParts tooLong = .accepted) :
    extensionOk = true ∧ rooted = false ∧ dotParts = false ∧ tooLong = false := by
  revert accepted
  cases extensionOk <;> cases rooted <;> cases dotParts <;> cases tooLong <;> decide

/-- A file is written only inside a bound folder, through no symbolic link and
never over a folder. -/
theorem saveWrite_replaced (boundIsFolder rooted throughSymlink targetIsFolder : Bool)
    (replaced : saveWrite boundIsFolder rooted throughSymlink targetIsFolder = .replaced) :
    boundIsFolder = true ∧ rooted = false ∧ throughSymlink = false ∧ targetIsFolder = false := by
  revert replaced
  cases boundIsFolder <;> cases rooted <;> cases throughSymlink <;> cases targetIsFolder <;> decide

/-- A name `saveName` accepts, in a bound folder holding no link or folder of
that name, is written. -/
theorem accepted_name_is_written (extensionOk rooted dotParts tooLong : Bool)
    (accepted : saveName extensionOk rooted dotParts tooLong = .accepted) :
    saveWrite true rooted false false = .replaced := by
  have parts := saveName_accepted extensionOk rooted dotParts tooLong accepted
  simp [saveWrite, parts.2.1]

/-- A tool result is delivered only within both budgets, a record only within
its one. -/
theorem deliver_within_budget (shape : Shape) (output : Output)
    (withSvg responseOver totalOver canShrink : Bool)
    (delivered : fitStep shape output withSvg responseOver totalOver canShrink = .deliver) :
    totalOver = false ∧ (shape = .tool → responseOver = false) := by
  revert delivered
  cases shape <;> cases output <;> cases withSvg <;> cases responseOver <;> cases totalOver <;>
    cases canShrink <;> decide

/-- The SVG is dropped only while it is still there and was asked for, so at
most once per call. -/
theorem dropSvg_requires_svg (shape : Shape) (output : Output)
    (withSvg responseOver totalOver canShrink : Bool)
    (dropped : fitStep shape output withSvg responseOver totalOver canShrink = .dropSvg) :
    withSvg = true ∧ output ≠ .png := by
  revert dropped
  cases shape <;> cases output <;> cases withSvg <;> cases responseOver <;> cases totalOver <;>
    cases canShrink <;> decide

/-- The PNG is redrawn only when a smaller scale is left, so at most
`maxShrinks` times per call: with `dropSvg_requires_svg`, `deliver_as` ends. -/
theorem shrink_requires_room (shape : Shape) (output : Output)
    (withSvg responseOver totalOver canShrink : Bool)
    (shrunk : fitStep shape output withSvg responseOver totalOver canShrink = .shrinkPng) :
    canShrink = true ∧ totalOver = true := by
  revert shrunk
  cases shape <;> cases output <;> cases withSvg <;> cases responseOver <;> cases totalOver <;>
    cases canShrink <;> decide

/-- A result within its budgets is delivered as it is. -/
theorem fitting_result_is_delivered (shape : Shape) (output : Output) (withSvg canShrink : Bool) :
    fitStep shape output withSvg false false canShrink = .deliver := by
  cases shape <;> rfl

end Packs.Charts
