# `decision`

Multi-backend decision-model wrapper with typed `schema` decoding, deterministic `schema_hash`, provenance (`triggered_by`, `tags`), optional multimodal `images`, and automatic DefraDB `DecisionRecord` persistence.

## Operations (`op`)

- `decide` (default): ask typed questions (via `schema` or raw `questions`) over `context` (and optional `images`) and return calibrated probabilities + typed `record` + `schema_hash`.
- `health`: `GET /health` on a self-hosted endpoint (`d3_mini`, `systemone`, `nemotron`).
- `history`: query the caller's persisted `DecisionRecord` rows in DefraDB **newest-first** by `recorded_at` (RFC3339 UTC millisecond timestamp; legacy rows without `recorded_at` sort last). Supports `schema_name`, `schema_hash`, `triggered_by`, `tag`, `since`/`until` (inclusive RFC3339 UTC bounds on `recorded_at`, normalized to milliseconds), `limit` (1..=256), and `offset` (0..=100000) for paging. The response carries `order: "newest_first"`, `offset`, `count`, `has_more`, and `next_offset` when more rows exist — page by passing the previous `next_offset` back as `offset`. `tag` is pushed into the DefraDB query (`tags` is a String list, filtered with `_any`), so a tag-filtered page sees the newest matching rows rather than only the newest rows overall; `since` and `until` are applied in-plugin (DefraDB String filters have no `_geq`/`_leq`), so `offset` is applied after ordering and filtering and paging still visits each matching row exactly once. `next_offset` is `offset + count` either way.
- `help`: return protocol, provider, and limit metadata offline.

## Providers (`provider`)

| `provider` | Default `model` | Endpoint / Origin | API key (`api_key_env`) | Multimodal `images` |
| --- | --- | --- | --- | --- |
| `d3_mini` (default) | server loaded (`vllm-sr/d3` / `d3-mini`) | `endpoint` (`/v1/systemone`) | None | Yes |
| `systemone` | server loaded | `endpoint` (`/v1/systemone`) | None | Yes |
| `nemotron` | server loaded (e.g. Nemotron-3.5-Decision) | `endpoint` (`/v1/systemone`) | None | No (text-only) |
| `typesafe` | `jev-latest` | `https://api.typesafe.ai/v1/systemone` | `TYPESAFE_API_KEY` | Yes |
| `openrouter` | `typesafe/jev-1.14` | `https://openrouter.ai/api/v1/decisions` | `OPENROUTER_API_KEY` | Yes |
| `openai` | `gpt-6-luna` | `https://api.openai.com/v1/decisions` | `OPENAI_API_KEY` | Yes |
| `google` | `gemini-decision-2` | `https://generativelanguage.googleapis.com/v1beta/decisions` | `GEMINI_API_KEY` | Yes |

- Self-hosted `endpoint`: `local` (-> `http://127.0.0.1:8000`, configurable via `GENTS_DECISION_PORT`; forward a remote server over SSH/loopback if hosted on another machine) or a bare `http(s)://host[:port]` origin allowed by `OutboundHttp`.
- Hosted providers pin their HTTPS origin and refuse custom `endpoint` so allow-listed keys are never redirected.

## Schema vs Questions

Pass **either** `schema` **or** `questions`:

- **`schema`** (recommended — decodes a typed `record` and defaults `record: true` for DefraDB `DecisionRecord`):
  - `{"type": "boolean", "instructions": "...", "threshold": 0.5}` -> compiles to `noul`, decodes to `bool`.
  - `{"type": "enum", "instructions": "...", "values": [...]}` (or `"options": {...}`) -> compiles to `choice`, decodes to string.
  - `{"type": "score", "instructions": "...", "scale": [...]}` -> compiles to `score`, decodes to expected score number.
- **`questions`**: 1..=16 raw `noul`, `choice`, or `score` questions (defaults `record: false` unless `record: true`).

## Provenance & Persistence

- `triggered_by`: optional source label (e.g. `"trigger:inbox-triage"`, `"tool:darwin/act"`).
- `tags`: optional up to 16 short classification tags.
- `record`: persists one `DecisionRecord` row via plugin `writes` (host stamps `caller_did`; plugin stamps `recorded_at` UTC timestamp and `schema_hash`; attached image SHA-256 digests are recorded as `_image_hashes` inside `context_json`; raw image bytes and API keys are never persisted).

## Failures

Every failure returns `{"ok": false, "error": "...", "retryable": bool}` (`retryable` is `true` only on transient transport/overload errors). Treat a failure as an error, never as a "no" or low risk score.
