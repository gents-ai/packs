# `gents/decision`

Multi-backend decision-model pack for Gents agents, triggers, and packs.

## Supported backends

- **Local / self-hosted (`/v1/systemone`, no API key):**
  - `d3_mini` (default): `vllm-sr/d3-mini` (multimodal)
  - `systemone`: any OpenAI/System One `/v1/systemone` server
  - `nemotron`: `nvidia/NVIDIA-Nemotron-3.5-Decision-8B-NVFP4` (text-only)
  - Configure local port via `GENTS_DECISION_PORT` (defaults to `8000`), or pass `endpoint` (`local` or bare `http(s)://host[:port]`; for a remote self-hosted box, forward it to loopback e.g. `ssh -N -L 8000:127.0.0.1:8000 <host>`).
- **Hosted APIs (pinned HTTPS origin + allow-listed `manifold.env` key):**
  - `typesafe` (`TYPESAFE_API_KEY`, `jev-latest`)
  - `openrouter` (`OPENROUTER_API_KEY`, `typesafe/jev-1.14`)
  - `openai` (`OPENAI_API_KEY`, `gpt-6-luna`)
  - `google` (`GEMINI_API_KEY`, `gemini-decision-2`)

## Schema-driven persistence & Rust SDK

- Pass a typed `schema` (`{name, fields}`) to receive calibrated `answers`, a flat typed `record`, a deterministic `schema_hash`, and automatic DefraDB `DecisionRecord` persistence (`caller_did` stamped by the host, plus optional `triggered_by` and `tags`).
- Query past decisions with `op: "history"` (scoped to `$caller.did`, filterable by `schema_name`, `schema_hash`, `triggered_by`, and `tag`).
- Rust plugin consumers can use the typed SDK in `sdk/` (`TypedDecision`, `DecisionSchema`, `DecisionRequest`, `DecisionReply`).
