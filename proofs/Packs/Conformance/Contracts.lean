import Proofs.Conformance.Family
import Packs

/-! The contract program of this repository: the conformance families its own
models declare, in the snapshot shape the Gents tools read. It imports
`Proofs.Conformance.Family` for the family machinery and never
`Proofs.Conformance.Contracts.*`, so no Gents family is emitted here. -/

namespace Packs.Conformance.Contracts

open Conformance

def contractJsonBegin : String :=
  "---BEGIN GENTS LEAN CONTRACT JSON---"

def contractJsonEnd : String :=
  "---END GENTS LEAN CONTRACT JSON---"

/-- Every `@[conformance_function]` and `@[conformance_family]` in the import
closure, by key. -/
def allEntries : List (String × Lean.Json) :=
  conformance_remaining_entries%

def snapshotFamiliesJson : String :=
  (Lean.Json.mkObj allEntries).compress

def snapshotVocabulariesJson : String :=
  (conformance_vocabularies%).compress

def snapshotJson : String :=
  "{"
    ++ "\"families\":" ++ snapshotFamiliesJson ++ ","
    ++ "\"family_vocabularies\":" ++ snapshotVocabulariesJson
    ++ "}"

def main : IO Unit := do
  IO.println contractJsonBegin
  IO.println snapshotJson
  IO.println contractJsonEnd

end Packs.Conformance.Contracts

def main : IO Unit :=
  Packs.Conformance.Contracts.main
