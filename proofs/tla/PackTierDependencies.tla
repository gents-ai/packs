---- MODULE PackTierDependencies ----
\* lean: none
\* crates: none
\* models: Packs.Tier.mayDependOn
\* paths: packs/core, packs/experimental

\* Authors of the packs in this repository declare and retire dependencies
\* between packs in any order. A pack is core (packs/core) or experimental
\* (packs/experimental); `MayDependOn` restates `Packs.Tier.mayDependOn`, the
\* rule a declaration is admitted by. Whatever the order of declarations,
\* nothing a core pack depends on, directly or through other packs, is
\* experimental.
\*
\* Safeguards, each removed by one constant:
\*   Guarded  a dependency is declared only when the tier rule admits it;
\*            without it any pack may depend on any other.

CONSTANTS Packs, CorePacks, Guarded

VARIABLES deps
vars == <<deps>>

Tier(pack) == IF pack \in CorePacks THEN "core" ELSE "experimental"

MayDependOn(dependent, dependency) ==
  ~(Tier(dependent) = "core" /\ Tier(dependency) = "experimental")

Init == deps = {}

Declare(dependent, dependency) ==
  /\ dependent # dependency
  /\ <<dependent, dependency>> \notin deps
  /\ Guarded => MayDependOn(dependent, dependency)
  /\ deps' = deps \cup {<<dependent, dependency>>}

Retire(dependent, dependency) ==
  /\ <<dependent, dependency>> \in deps
  /\ deps' = deps \ {<<dependent, dependency>>}

DeclareAny == \E dependent, dependency \in Packs : Declare(dependent, dependency)
RetireAny == \E dependent, dependency \in Packs : Retire(dependent, dependency)

Next == DeclareAny \/ RetireAny

Spec == Init /\ [][Next]_vars

\* The packs reachable from `pack` along declared dependencies.
RECURSIVE Reach(_, _)
Reach(frontier, seen) ==
  LET next == {edge[2] : edge \in {e \in deps : e[1] \in frontier}} \ seen
  IN IF next = {} THEN seen ELSE Reach(next, seen \cup next)

Closure(pack) == Reach({pack}, {})

CoreClosed == \A pack \in CorePacks : Closure(pack) \subseteq CorePacks
====
