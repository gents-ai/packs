import Proofs.Conformance.Family

/-! The decisions of the `decision` pack's plugin
(`packs/experimental/decision/plugins/decision`): which typed questions it
accepts, which provider/endpoint a call routes to, whether a provider requires
an allow-listed API key or supports multimodal images, what one round does,
whether a backend's answer fits the question asked, and which failures a caller
may retry. Each `conformance_function` is replayed over its whole domain by the
plugin's `cargo test` against the production Rust. -/

namespace Packs.Decision

/-! ## Operations & Providers -/

/-- The call's `op` field. -/
inductive Op where
  | decide
  | health
  | history
  | help
  deriving DecidableEq, Repr, Lean.ToJson

/-- Supported decision backends. -/
inductive Provider where
  | d3Mini
  | systemone
  | nemotron
  | typesafe
  | openrouter
  | openai
  | google
  deriving DecidableEq, Repr, Lean.ToJson

/-- Whether a provider requires an allow-listed API key from `manifold.env`. -/
@[conformance_function]
def providerRequiresKey (provider : Provider) : Bool :=
  match provider with
  | .d3Mini | .systemone | .nemotron => false
  | .typesafe | .openrouter | .openai | .google => true

/-- Whether a provider accepts multimodal `images` alongside text/JSON context. -/
@[conformance_function]
def providerSupportsImages (provider : Provider) : Bool :=
  match provider with
  | .nemotron => false
  | .d3Mini | .systemone | .typesafe | .openrouter | .openai | .google => true

/-- Local and fleet self-hosted providers never require an API key. -/
theorem local_providers_need_no_key :
    providerRequiresKey .d3Mini = false ∧
    providerRequiresKey .systemone = false ∧
    providerRequiresKey .nemotron = false := ⟨rfl, rfl, rfl⟩

/-- Nemotron is strictly text-only; images are refused before sending. -/
theorem nemotron_refuses_images :
    providerSupportsImages .nemotron = false := rfl

/-! ## Questions -/

/-- A question's `type`; `unknown` is any other word, or none. -/
inductive QuestionType where
  | choice
  | noul
  | score
  | unknown
  deriving DecidableEq, Repr, Lean.ToJson

/-- A question's `criteria`. -/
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

theorem accepted_iff (questionType : QuestionType) (criteria : Criteria) :
    questionAccepted questionType criteria = true ↔
      ((questionType = .noul ∧ criteria = .absent) ∨
       (questionType = .choice ∧ criteria = .options) ∨
       (questionType = .score ∧ criteria = .labels)) := by
  cases questionType <;> cases criteria <;> decide

theorem unknown_type_is_refused (criteria : Criteria) :
    questionAccepted .unknown criteria = false := by
  cases criteria <;> rfl

/-! ## Endpoint routing -/

/-- The call's `endpoint` field: a named preset, a bare `http(s)://host[:port]`
origin, or an invalid value. -/
inductive EndpointArg where
  | absent
  | null
  | localPreset
  | spark1
  | spark2
  | explicitOrigin
  | originWithPath
  | originWithUserinfo
  | unknownName
  | notText
  deriving DecidableEq, Repr, Lean.ToJson

/-- Where the one request goes for self-hosted/systemone providers. -/
inductive Route where
  | localPreset
  | spark1
  | spark2
  | explicitOrigin
  | rejected
  deriving DecidableEq, Repr, Lean.ToJson

@[conformance_function]
def route (endpoint : EndpointArg) : Route :=
  match endpoint with
  | .absent | .null | .localPreset => .localPreset
  | .spark1 => .spark1
  | .spark2 => .spark2
  | .explicitOrigin => .explicitOrigin
  | .originWithPath | .originWithUserinfo | .unknownName | .notText => .rejected

theorem named_presets_are_kept :
    route .localPreset = .localPreset ∧
    route .spark1 = .spark1 ∧
    route .spark2 = .spark2 := ⟨rfl, rfl, rfl⟩

theorem unsafe_origins_are_rejected :
    route .originWithPath = .rejected ∧
    route .originWithUserinfo = .rejected := ⟨rfl, rfl⟩

/-! ## One round -/

/-- What `run` does with a valid call. -/
inductive Round where
  | help
  | answer
  | refuseNoHttp
  | refuseMissingKey
  | refuseImages
  | refuseWork
  | requestHttp
  | requestData
  deriving DecidableEq, Repr, Lean.ToJson

/-- Selects the next round for a valid call. -/
@[conformance_function]
def round
    (op : Op)
    (hasResults : Bool)
    (httpOffered : Bool)
    (keyPresent : Bool)
    (imagesAllowed : Bool)
    (workFits : Bool) : Round :=
  match op with
  | .help => .help
  | .history =>
      if hasResults then .answer else .requestData
  | .health =>
      if hasResults then .answer
      else if !httpOffered then .refuseNoHttp
      else .requestHttp
  | .decide =>
      if hasResults then .answer
      else if !httpOffered then .refuseNoHttp
      else if !keyPresent then .refuseMissingKey
      else if !imagesAllowed then .refuseImages
      else if !workFits then .refuseWork
      else .requestHttp

theorem help_needs_no_http
    (hasResults httpOffered keyPresent imagesAllowed workFits : Bool) :
    round .help hasResults httpOffered keyPresent imagesAllowed workFits = .help := rfl

theorem decide_request_iff
    (hasResults httpOffered keyPresent imagesAllowed workFits : Bool) :
    round .decide hasResults httpOffered keyPresent imagesAllowed workFits = .requestHttp ↔
      (hasResults = false ∧ httpOffered = true ∧ keyPresent = true ∧
       imagesAllowed = true ∧ workFits = true) := by
  cases hasResults <;> cases httpOffered <;> cases keyPresent <;>
    cases imagesAllowed <;> cases workFits <;> decide

/-! ## Reading answers -/

/-- The value an answer holds under the key named after the question's type. -/
inductive AnswerValue where
  | number
  | text
  | absent
  deriving DecidableEq, Repr, Lean.ToJson

@[conformance_function]
def answerFits (asked answered : QuestionType) (value : AnswerValue) : Bool :=
  match asked, answered, value with
  | .noul, .noul, .number => true
  | .score, .score, .number => true
  | .choice, .choice, .text => true
  | _, _, _ => false

theorem fitting_answer_has_asked_type (asked answered : QuestionType) (value : AnswerValue)
    (fits : answerFits asked answered value = true) :
    answered = asked ∧ asked ≠ .unknown ∧ value ≠ .absent := by
  revert fits
  cases asked <;> cases answered <;> cases value <;> decide

/-! ## Failures -/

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

@[conformance_function]
def refusalRetryable (status : Status) : Bool :=
  match refusalClass status with
  | .busy | .failed => true
  | _ => false

theorem permanent_refusals_are_not_retryable :
    refusalRetryable .unauthorized = false ∧
    refusalRetryable .forbidden = false ∧
    refusalRetryable .badRequest = false ∧
    refusalRetryable .unprocessable = false ∧
    refusalRetryable .notFound = false ∧
    refusalRetryable .redirect = false := ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩

inductive HostError where
  | timedOut
  | unreachable
  | dropped
  | cutOff
  | hostRefused
  deriving DecidableEq, Repr, Lean.ToJson

@[conformance_function]
def hostErrorRetryable (kind : HostError) : Bool :=
  match kind with
  | .timedOut | .unreachable | .dropped | .cutOff => true
  | .hostRefused => false

theorem host_refusal_is_not_retryable :
    hostErrorRetryable .hostRefused = false := rfl

end Packs.Decision
