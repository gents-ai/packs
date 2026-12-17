import Proofs.Conformance.Family

/-! The host-driven web tools of `packs/core/web`
(`plugins/web_runtime/src/lib.rs`): which URLs a tool may request, which
redirects it follows, which modes and limits a call may name, and how many
requests a round and a call may make. -/

namespace Packs.Web

open Lean Conformance

inductive Scheme where
  | https
  | http
  | other
  deriving DecidableEq, Repr, ToJson

/-- The host of a URL as `validate_url` tells them apart. -/
inductive HostClass where
  | publicName
  /-- `localhost`, or a name under `.localhost`, `.local` or `.internal`. -/
  | localName
  | publicIp
  /-- A private or special-use IP literal. -/
  | privateIp
  deriving DecidableEq, Repr, ToJson

inductive UrlVerdict where
  | admitted
  | invalid
  | notHttps
  | userinfo
  | localHost
  | privateIp
  deriving DecidableEq, Repr, ToJson

/-- `validate_url`: the URL parses, is HTTPS, carries no userinfo and names a
public host. -/
@[conformance_function]
def urlAdmission (parses : Bool) (scheme : Scheme) (hasUserinfo : Bool) (host : HostClass) :
    UrlVerdict :=
  if !parses then .invalid
  else if scheme != .https then .notHttps
  else if hasUserinfo then .userinfo
  else match host with
    | .localName => .localHost
    | .privateIp => .privateIp
    | .publicName | .publicIp => .admitted

/-- The private-network, loopback, link-local, shared-space, benchmark,
multicast and reserved ranges, on the first three octets of an IPv4 literal. -/
def Ipv4Special (a b c : Nat) : Prop :=
  a = 0 ∨ a = 10 ∨ a = 127 ∨ (a = 100 ∧ 64 ≤ b ∧ b < 128) ∨ (a = 169 ∧ b = 254) ∨
    (a = 172 ∧ 16 ≤ b ∧ b < 32) ∨ (a = 192 ∧ b = 168) ∨ (a = 192 ∧ b = 0 ∧ c = 0) ∨
    (a = 198 ∧ (b = 18 ∨ b = 19)) ∨ 224 ≤ a

instance (a b c : Nat) : Decidable (Ipv4Special a b c) := by
  unfold Ipv4Special
  infer_instance

/-- `ip_public` on an IPv4 literal. -/
def ipv4Public (a b c : Nat) : Bool := !decide (Ipv4Special a b c)

structure Ipv4Input where
  a : Nat
  b : Nat
  c : Nat
  d : Nat
  deriving ToJson

/-- Each special-use range at its edges, with the public addresses beside it. -/
@[conformance_family]
def ipv4Literals : Family Ipv4Input Bool where
  inputs :=
    [ ⟨0, 0, 0, 0⟩, ⟨1, 1, 1, 1⟩, ⟨8, 8, 8, 8⟩, ⟨9, 255, 255, 255⟩, ⟨10, 0, 0, 1⟩
    , ⟨10, 255, 255, 255⟩, ⟨11, 0, 0, 1⟩, ⟨100, 63, 255, 255⟩, ⟨100, 64, 0, 1⟩
    , ⟨100, 127, 255, 255⟩, ⟨100, 128, 0, 1⟩, ⟨126, 255, 255, 255⟩, ⟨127, 0, 0, 1⟩
    , ⟨127, 255, 255, 255⟩, ⟨128, 0, 0, 1⟩, ⟨169, 253, 0, 1⟩, ⟨169, 254, 169, 254⟩
    , ⟨169, 255, 0, 1⟩, ⟨172, 15, 255, 255⟩, ⟨172, 16, 0, 1⟩, ⟨172, 31, 255, 255⟩
    , ⟨172, 32, 0, 1⟩, ⟨192, 0, 0, 1⟩, ⟨192, 0, 1, 1⟩, ⟨192, 167, 0, 1⟩, ⟨192, 168, 1, 1⟩
    , ⟨192, 169, 0, 1⟩, ⟨198, 17, 0, 1⟩, ⟨198, 18, 0, 1⟩, ⟨198, 19, 255, 255⟩
    , ⟨198, 20, 0, 1⟩, ⟨223, 255, 255, 255⟩, ⟨224, 0, 0, 1⟩, ⟨239, 255, 255, 255⟩
    , ⟨255, 255, 255, 255⟩ ]
  model := fun i => ipv4Public i.a i.b i.c

/-- Redirects one request follows at most. -/
def maxRedirects : Nat := 5

/-- Whether a request that has followed `followed` redirects may follow no more. -/
def redirectsExhausted (followed : Nat) : Bool := decide (maxRedirects ≤ followed)

structure RedirectBudgetInput where
  followed : Nat
  deriving ToJson

/-- A first redirect, one more, the last one followed and the first refused. -/
@[conformance_family]
def redirectBudget : Family RedirectBudgetInput Bool where
  inputs := [⟨0⟩, ⟨1⟩, ⟨4⟩, ⟨5⟩]
  model := fun i => redirectsExhausted i.followed

/-- The `Location` of a redirect response. -/
inductive Location where
  /-- Missing, or not a URL once joined to the request's. -/
  | missing
  /-- A URL `urlAdmission` refuses. -/
  | forbidden
  | safe
  deriving DecidableEq, Repr, ToJson

inductive RedirectVerdict where
  | follow
  | limitExceeded
  | badLocation
  | unsafeTarget
  | leftOrigin
  | robotsDisallowed
  deriving DecidableEq, Repr, ToJson

/-- A 3xx response. `exhausted`: the request already followed `maxRedirects`;
`crawl`: the call is a `web_crawl` page under robots; `sameOrigin`: the target
has the seed's origin; `robotsAllows`: the site's robots.txt allows it. -/
@[conformance_function]
def redirectDecision (exhausted : Bool) (location : Location)
    (crawl sameOrigin robotsAllows : Bool) : RedirectVerdict :=
  if exhausted then .limitExceeded else
  match location with
  | .missing => .badLocation
  | .forbidden => .unsafeTarget
  | .safe =>
    if crawl && !sameOrigin then .leftOrigin
    else if crawl && !robotsAllows then .robotsDisallowed
    else .follow

inductive Tool where
  | webFetch
  | webSearch
  | webCrawl
  deriving DecidableEq, Repr, ToJson

/-- The `mode` argument of a call. -/
inductive ModeArg where
  | absent
  | scan
  | read
  | deep
  | full
  | map
  | content
  /-- Any other string. -/
  | unknown
  deriving DecidableEq, Repr, ToJson

/-- `validate_args` on `mode`: a fetch reads at scan, read or deep, a crawl
runs full, map or content, and a search takes no mode. -/
@[conformance_function]
def modeAdmitted : Tool → ModeArg → Bool
  | _, .absent => true
  | .webFetch, .scan | .webFetch, .read | .webFetch, .deep => true
  | .webCrawl, .full | .webCrawl, .map | .webCrawl, .content => true
  | _, _ => false

/-- The numeric arguments of the three tools. -/
inductive Limit where
  | maxChars
  | offset
  | deadlineMs
  | maxResults
  | maxPages
  | mapLimit
  | maxDepth
  | maxTotalChars
  | perPageMax
  | deadlineS
  deriving DecidableEq, Repr, ToJson

def allTools : List Tool := [.webFetch, .webSearch, .webCrawl]

def allLimits : List Limit :=
  [ .maxChars, .offset, .deadlineMs, .maxResults, .maxPages, .mapLimit, .maxDepth
  , .maxTotalChars, .perPageMax, .deadlineS ]

/-- The largest unsigned integer an argument can carry. -/
def maxUnsigned : Nat := 2 ^ 64 - 1

/-- The inclusive range of a tool's numeric argument; `none` when the tool
does not take it. -/
def limitRange : Tool → Limit → Option (Nat × Nat)
  | .webFetch, .maxChars => some (200, 500000)
  | .webFetch, .offset => some (0, maxUnsigned)
  | .webFetch, .deadlineMs => some (500, 120000)
  | .webSearch, .maxResults => some (1, 12)
  | .webSearch, .deadlineMs => some (500, 120000)
  | .webCrawl, .maxPages => some (1, 200)
  | .webCrawl, .mapLimit => some (1, 1000)
  | .webCrawl, .maxDepth => some (0, 8)
  | .webCrawl, .maxTotalChars => some (1, 500000)
  | .webCrawl, .perPageMax => some (200, 40000)
  | .webCrawl, .deadlineS => some (1, 120)
  | _, _ => none

def limitAdmitted (tool : Tool) (limit : Limit) (value : Nat) : Bool :=
  match limitRange tool limit with
  | none => false
  | some (low, high) => decide (low ≤ value) && decide (value ≤ high)

structure LimitInput where
  tool : Tool
  limit : Limit
  value : Nat
  deriving ToJson

/-- The values replayed for one argument: both ends of its range and their
outer neighbours, or a few values when the tool does not take it. -/
def limitProbes (tool : Tool) (limit : Limit) : List Nat :=
  match limitRange tool limit with
  | none => [0, 1, 500]
  | some (low, high) =>
    ([low - 1, low, low + 1, high - 1, high, high + 1].filter (· ≤ maxUnsigned)).eraseDups

/-- Every argument of every tool at the edges of its range. -/
@[conformance_family]
def limits : Family LimitInput Bool where
  inputs := allTools.flatMap fun tool => allLimits.flatMap fun limit =>
    (limitProbes tool limit).map fun value => ⟨tool, limit, value⟩
  model := fun i => limitAdmitted i.tool i.limit i.value

/-- Requests one round carries at most, rounds one call makes at most, and
requests one call makes at most. -/
def maxRoundRequests : Nat := 16
def maxRounds : Nat := 64
def maxRequests : Nat := 256

inductive DispatchVerdict where
  /-- The round's requests go to the host. -/
  | batch
  /-- The call ends with a `round_limit` error and what it has. -/
  | roundLimit
  /-- The call ends with what it has. -/
  | finish
  deriving DecidableEq, Repr, ToJson

/-- The state a round starts from: admissible requests waiting, requests made
so far, rounds made so far. -/
structure DispatchInput where
  queued : Nat
  requestCount : Nat
  round : Nat
  deriving ToJson

structure DispatchOutput where
  verdict : DispatchVerdict
  batch : Nat
  deriving ToJson, DecidableEq, Repr

/-- The end of `run`: how many waiting requests the next round carries. -/
def dispatch (i : DispatchInput) : DispatchOutput :=
  let batch := min i.queued (min maxRoundRequests (maxRequests - i.requestCount))
  if batch = 0 then ⟨.finish, 0⟩
  else if maxRounds ≤ i.round then ⟨.roundLimit, 0⟩
  else ⟨.batch, batch⟩

@[conformance_family]
def dispatches : Family DispatchInput DispatchOutput where
  inputs :=
    [ ⟨0, 0, 0⟩, ⟨1, 0, 0⟩, ⟨12, 0, 0⟩, ⟨16, 0, 1⟩, ⟨17, 0, 1⟩, ⟨40, 16, 2⟩
    , ⟨40, 239, 20⟩, ⟨40, 240, 20⟩, ⟨40, 250, 20⟩, ⟨40, 255, 20⟩, ⟨40, 256, 20⟩
    , ⟨40, 300, 20⟩, ⟨3, 10, 63⟩, ⟨3, 10, 64⟩, ⟨3, 10, 65⟩, ⟨0, 10, 64⟩, ⟨3, 256, 64⟩ ]
  model := dispatch

/-- Only an HTTPS URL without userinfo and with a public host is requested. -/
theorem urlAdmission_admitted (parses : Bool) (scheme : Scheme) (hasUserinfo : Bool)
    (host : HostClass) (admitted : urlAdmission parses scheme hasUserinfo host = .admitted) :
    parses = true ∧ scheme = .https ∧ hasUserinfo = false ∧
      (host = .publicName ∨ host = .publicIp) := by
  revert admitted
  cases parses <;> cases scheme <;> cases hasUserinfo <;> cases host <;> decide

/-- No special-use IPv4 literal is public, and every other one is. -/
theorem ipv4_special_use_is_not_public (a b c : Nat) (special : Ipv4Special a b c) :
    ipv4Public a b c = false := by
  simp [ipv4Public, special]

theorem ipv4_public_iff (a b c : Nat) : ipv4Public a b c = true ↔ ¬Ipv4Special a b c := by
  simp [ipv4Public]

/-- The RFC 1918 networks and the loopback network are never public. -/
theorem ipv4_private_networks_refused (b c : Nat) :
    ipv4Public 10 b c = false ∧ ipv4Public 127 b c = false ∧ ipv4Public 192 168 c = false ∧
      (16 ≤ b → b < 32 → ipv4Public 172 b c = false) := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · exact ipv4_special_use_is_not_public _ _ _ (by simp [Ipv4Special])
  · exact ipv4_special_use_is_not_public _ _ _ (by simp [Ipv4Special])
  · exact ipv4_special_use_is_not_public _ _ _ (by simp [Ipv4Special])
  · intro low high
    exact ipv4_special_use_is_not_public _ _ _ (by simp [Ipv4Special, low, high])

/-- A redirect is followed only within the limit, to a URL `urlAdmission`
admits, and for a crawl only inside the seed's origin and its robots.txt. -/
theorem redirect_followed (exhausted : Bool) (location : Location)
    (crawl sameOrigin robotsAllows : Bool)
    (followed : redirectDecision exhausted location crawl sameOrigin robotsAllows = .follow) :
    exhausted = false ∧ location = .safe ∧
      (crawl = true → sameOrigin = true ∧ robotsAllows = true) := by
  revert followed
  cases exhausted <;> cases location <;> cases crawl <;> cases sameOrigin <;>
    cases robotsAllows <;> decide

/-- A request follows at most `maxRedirects` redirects, whatever they name. -/
theorem redirect_chain_bounded (followed : Nat) (location : Location)
    (crawl sameOrigin robotsAllows : Bool)
    (follows : redirectDecision (redirectsExhausted followed) location crawl sameOrigin robotsAllows
      = .follow) :
    followed + 1 ≤ maxRedirects := by
  have within := (redirect_followed _ _ _ _ _ follows).1
  simp [redirectsExhausted] at within
  omega

/-- A fetch or search follows every safe redirect within the limit. -/
theorem fetch_follows_safe_redirect (sameOrigin robotsAllows : Bool) :
    redirectDecision false .safe false sameOrigin robotsAllows = .follow := rfl

/-- A search takes no mode, and no tool takes an unknown one. -/
theorem search_takes_no_mode (modeArg : ModeArg) (admitted : modeAdmitted .webSearch modeArg = true) :
    modeArg = .absent := by
  revert admitted
  cases modeArg <;> decide

theorem unknown_mode_refused (tool : Tool) : modeAdmitted tool .unknown = false := by
  cases tool <;> rfl

/-- A fetch mode is never a crawl mode: no call's mode is read as the other
tool's. -/
theorem fetch_and_crawl_modes_disjoint (modeArg : ModeArg)
    (fetch : modeAdmitted .webFetch modeArg = true) (crawl : modeAdmitted .webCrawl modeArg = true) :
    modeArg = .absent := by
  revert fetch crawl
  cases modeArg <;> decide

/-- An admitted numeric argument is one the tool takes, within its range. -/
theorem limitAdmitted_within (tool : Tool) (limit : Limit) (value : Nat)
    (admitted : limitAdmitted tool limit value = true) :
    ∃ low high, limitRange tool limit = some (low, high) ∧ low ≤ value ∧ value ≤ high := by
  unfold limitAdmitted at admitted
  split at admitted
  · cases admitted
  · rename_i low high range
    simp only [Bool.and_eq_true, decide_eq_true_eq] at admitted
    exact ⟨low, high, range, admitted.1, admitted.2⟩

/-- A crawl is admitted at most 200 pages, 8 levels deep, for 120 seconds. -/
theorem crawl_limits_bounded (pages depth seconds : Nat)
    (pagesAdmitted : limitAdmitted .webCrawl .maxPages pages = true)
    (depthAdmitted : limitAdmitted .webCrawl .maxDepth depth = true)
    (secondsAdmitted : limitAdmitted .webCrawl .deadlineS seconds = true) :
    pages ≤ 200 ∧ depth ≤ 8 ∧ seconds ≤ 120 := by
  simp [limitAdmitted, limitRange] at pagesAdmitted depthAdmitted secondsAdmitted
  omega

/-- A round carries at most `maxRoundRequests` requests and never takes the
call past `maxRequests`. -/
theorem dispatch_batch_bounded (i : DispatchInput) :
    (dispatch i).batch ≤ maxRoundRequests ∧
      (i.requestCount ≤ maxRequests → i.requestCount + (dispatch i).batch ≤ maxRequests) := by
  unfold dispatch
  simp only
  split
  · simp
  · split
    · simp
    · simp only
      omega

/-- A round goes to the host only while rounds are left, with at least one
request. -/
theorem dispatch_batch_within_rounds (i : DispatchInput) (sent : (dispatch i).verdict = .batch) :
    i.round < maxRounds ∧ 0 < (dispatch i).batch := by
  unfold dispatch at sent ⊢
  simp only at sent ⊢
  split at sent
  · cases sent
  · split at sent
    · cases sent
    · rename_i nonzero within
      simp only [if_neg nonzero, if_neg within]
      omega

/-- A call that has made `maxRequests` requests makes no more. -/
theorem dispatch_stops_at_request_limit (i : DispatchInput) (spent : maxRequests ≤ i.requestCount) :
    dispatch i = ⟨.finish, 0⟩ := by
  unfold dispatch
  have none : min i.queued (min maxRoundRequests (maxRequests - i.requestCount)) = 0 := by omega
  simp [none]

end Packs.Web
