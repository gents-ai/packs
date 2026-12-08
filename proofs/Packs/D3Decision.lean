import Proofs.Conformance.Family

/-! The decisions of the `d3_decision` pack's plugin
(`packs/experimental/d3_decision/plugins/d3_decision`): which questions it
accepts, which server a call is routed to, what one round does, whether D3's
answer fits the question asked, and which failures a caller may retry. Each
`conformance_function` is replayed over its whole domain by the plugin's
`cargo test` against the Rust that takes the decision. -/

namespace Packs.D3Decision

/-! ## Questions -/

/-- A question's `type`; `unknown` is any other word, or none. -/
inductive QuestionType where
  | choice
  | noul
  | score
  | unknown
  deriving DecidableEq, Repr, Lean.ToJson

/-- A question's `criteria`. `options` is an object of 2 to 32 names, each
mapped to a description or null; `labels` an array of 2 to 32 strings. The
`Miscounted` shapes hold too few or too many entries, the `Mistyped` ones an
entry of another type; `scalar` is neither an object nor an array. -/
inductive Criteria where
  | absent
  | options
  | optionsMiscounted
  | optionsMistyped
  | labels
  | labelsMiscounted
  | labelsMistyped
  | scalar
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether `check_question` accepts a question with nonempty instructions and
no unknown field. -/
@[conformance_function]
def questionAccepted (questionType : QuestionType) (criteria : Criteria) : Bool :=
  match questionType, criteria with
  | .noul, .absent => true
  | .choice, .options => true
  | .score, .labels => true
  | _, _ => false

/-- Each type takes exactly one criteria shape. -/
theorem accepted_iff (questionType : QuestionType) (criteria : Criteria) :
    questionAccepted questionType criteria = true ↔
      ((questionType = .noul ∧ criteria = .absent) ∨
       (questionType = .choice ∧ criteria = .options) ∨
       (questionType = .score ∧ criteria = .labels)) := by
  cases questionType <;> cases criteria <;> decide

/-- A question of no known type is never sent to D3. -/
theorem unknown_type_is_refused (criteria : Criteria) :
    questionAccepted .unknown criteria = false := by
  cases criteria <;> rfl

/-! ## Routing -/

/-- The call's `server` field. -/
inductive ServerArg where
  | absent
  | null
  | spark1
  | spark2
  | unknownName
  | notText
  deriving DecidableEq, Repr, Lean.ToJson

/-- Where the one request goes. -/
inductive Route where
  | spark1
  | spark2
  | rejected
  deriving DecidableEq, Repr, Lean.ToJson

@[conformance_function]
def route (server : ServerArg) : Route :=
  match server with
  | .absent | .null | .spark1 => .spark1
  | .spark2 => .spark2
  | .unknownName | .notText => .rejected

/-- A caller that names a server is never routed to the other one. -/
theorem named_server_is_kept :
    route .spark1 = .spark1 ∧ route .spark2 = .spark2 := ⟨rfl, rfl⟩

/-- Only an unnamed server falls back, and only to spark-1. -/
theorem spark2_only_when_named (server : ServerArg) (routed : route server = .spark2) :
    server = .spark2 := by
  revert routed
  cases server <;> decide

/-! ## One round -/

/-- What `run` does with a valid call. -/
inductive Round where
  | answer
  | refuseNoHttp
  | refuseWork
  | request
  deriving DecidableEq, Repr, Lean.ToJson

/-- `hasResults`: the host returned the request's answer. `httpOffered`: the
host offers HTTP calls. `workFits`: the context read once per question is
within the work bound. -/
@[conformance_function]
def round (hasResults httpOffered workFits : Bool) : Round :=
  if hasResults then .answer
  else if !httpOffered then .refuseNoHttp
  else if !workFits then .refuseWork
  else .request

/-- A request is handed to the host only when it can be sent and answered in
time. -/
theorem request_iff (hasResults httpOffered workFits : Bool) :
    round hasResults httpOffered workFits = .request ↔
      (hasResults = false ∧ httpOffered = true ∧ workFits = true) := by
  cases hasResults <;> cases httpOffered <;> cases workFits <;> decide

/-- One request per call: a round that holds the answer never asks again. -/
theorem results_end_the_call (httpOffered workFits : Bool) :
    round true httpOffered workFits = .answer := rfl

/-! ## Reading D3's answer -/

/-- The value an answer holds under the key named after the question's type. -/
inductive AnswerValue where
  | number
  | text
  | absent
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether an answer fits the question asked (`answer_fits`): it carries the
asked type, with a probability for `noul`, a score for `score` and an option
name for `choice`. -/
@[conformance_function]
def answerFits (asked answered : QuestionType) (value : AnswerValue) : Bool :=
  match asked, answered, value with
  | .noul, .noul, .number => true
  | .score, .score, .number => true
  | .choice, .choice, .text => true
  | _, _, _ => false

/-- An answer of another type is never returned for a question. -/
theorem fitting_answer_has_asked_type (asked answered : QuestionType) (value : AnswerValue)
    (fits : answerFits asked answered value = true) :
    answered = asked ∧ asked ≠ .unknown ∧ value ≠ .absent := by
  revert fits
  cases asked <;> cases answered <;> cases value <;> decide

/-- A probability or score is a number, never text. -/
theorem numeric_answers_hold_numbers (answered : QuestionType) (value : AnswerValue) :
    (answerFits .noul answered value = true → value = .number) ∧
    (answerFits .score answered value = true → value = .number) := by
  cases answered <;> cases value <;> decide

/-! ## Failures -/

/-- An HTTP status other than 200. -/
inductive Status where
  | unauthorized
  | forbidden
  | badRequest
  | unprocessable
  | tooManyRequests
  | unavailable
  | internal
  | gatewayTimeout
  | notFound
  | redirect
  deriving DecidableEq, Repr, Lean.ToJson

/-- What `refusal` tells the caller. -/
inductive Refusal where
  | token
  | rejected
  | busy
  | failed
  | other
  deriving DecidableEq, Repr, Lean.ToJson

@[conformance_function]
def refusalClass (status : Status) : Refusal :=
  match status with
  | .unauthorized | .forbidden => .token
  | .badRequest | .unprocessable => .rejected
  | .tooManyRequests | .unavailable => .busy
  | .internal | .gatewayTimeout => .failed
  | .notFound | .redirect => .other

/-- Whether the same call may succeed later unchanged. -/
@[conformance_function]
def refusalRetryable (status : Status) : Bool :=
  match refusalClass status with
  | .busy | .failed => true
  | _ => false

/-- Only a server-side condition is retryable: a call D3 refused for what it
holds is never offered again unchanged. -/
theorem retryable_iff_server_side (status : Status) :
    refusalRetryable status = true ↔
      (refusalClass status = .busy ∨ refusalClass status = .failed) := by
  cases status <;> decide

theorem caller_errors_are_final :
    refusalRetryable .unauthorized = false ∧ refusalRetryable .forbidden = false ∧
    refusalRetryable .badRequest = false ∧ refusalRetryable .unprocessable = false :=
  ⟨rfl, rfl, rfl, rfl⟩

/-- Why the host could not complete the request. -/
inductive HostError where
  | timedOut
  | unreachable
  | requestFailed
  | cutOff
  | refused
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a host error is transient (`host_error`): everything but the
host's own refusal of the request. -/
@[conformance_function]
def hostErrorRetryable (hostError : HostError) : Bool :=
  match hostError with
  | .refused => false
  | _ => true

theorem host_refusal_is_final (hostError : HostError) :
    hostErrorRetryable hostError = false ↔ hostError = .refused := by
  cases hostError <;> decide

end Packs.D3Decision
