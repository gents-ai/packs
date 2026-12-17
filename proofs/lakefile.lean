import Lake
open Lake DSL

package packs_proofs where
  leanOptions := #[
    ⟨`autoImplicit, false⟩
  ]

-- The Gents proofs this repository builds on, at the Gents commit the packs
-- are written against. Bump the revision together with `lake update proofs`.
require proofs from git
  "https://github.com/gents-ai/gents" @ "166fe2a0bb19acd0e2268dc7d2b4256afa54f5fa" / "crates/gents/proofs"

@[default_target]
lean_lib Packs where
  srcDir := "."

/-- The toolchain's `lib`, which holds the `libgmp.a` and `libuv.a` a Lean
executable links. The bundled compiler searches it by itself; a system
compiler (`LEAN_CC=/usr/bin/clang`, which macOS needs) does not. -/
def toolchainLib : String :=
  run_io do return ((← Lean.findSysroot) / "lib").toString

-- The contract program is built by `lake build` and found by name:
-- `.lake/build/bin/contracts`, or `lake exe contracts`.
@[default_target]
lean_exe contracts where
  root := `Packs.Conformance.Contracts
  moreLinkArgs := #["-L" ++ toolchainLib]
