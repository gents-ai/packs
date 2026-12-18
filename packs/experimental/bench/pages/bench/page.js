import {
  Badge,
  BarChart,
  Button,
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  EmptyState,
  ErrorState,
  Grid,
  Input,
  LastUpdated,
  LoadingState,
  NAV_AREA,
  PLUGIN_PAGE_AREA,
  Page,
  Select,
  Separator,
  Stat,
  Tabs,
  Textarea,
  toast,
} from '@gents/ux-sdk'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { jsx, jsxs } from 'react/jsx-runtime'

// ---- logic: pure functions, tested by tests/*_test.mjs ----

export const BASELINES_SURFACE = 'bench-baselines'
export const LIST_BASELINES_TOOL = 'list_bench_baselines'
export const UPSERT_BASELINE_TOOL = 'upsert_bench_baseline'

export const BASELINE_FIELDS = [
  'baseline_id',
  'model_id',
  'model_label',
  'model_family',
  'checkpoint',
  'suite_id',
  'suite_category',
  'split',
  'pass_rate_bp',
  'passed_trials',
  'total_trials',
  'input_tokens',
  'output_tokens',
  'cost_usd_micros',
  'recorded_at',
  'notes',
]

export const BENCH_SUITES = [
  { id: 'composite-apps', label: 'Composite Apps', shortLabel: 'Composite', cases: 4 },
  { id: 'access-matrix', label: 'Access Matrix', shortLabel: 'Access', cases: 4 },
  { id: 'org-lifecycle', label: 'Org Lifecycle', shortLabel: 'Org Life', cases: 3 },
  { id: 'breaking-migration', label: 'Breaking Migration', shortLabel: 'Migration', cases: 4 },
  { id: 'live-views', label: 'Live Views', shortLabel: 'Live Views', cases: 3 },
  { id: 'operations-triage', label: 'Operations Triage', shortLabel: 'Ops Triage', cases: 4 },
  { id: 'inherited-node-repair', label: 'Inherited Node Repair', shortLabel: 'Node Repair', cases: 3 },
  { id: 'pack-release-lifecycle', label: 'Pack Release Lifecycle', shortLabel: 'Pack Release', cases: 3 },
]

const BENCH_SUITE_IDS = new Set(BENCH_SUITES.map((s) => s.id))

export const REFERENCE_BASELINES = [
  // gpt-6.3-astra (16/28 = 57.1%)
  { baseline_id: 'ref:gpt-6.3-astra:composite-apps', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 7500, passed_trials: 3, total_trials: 4, input_tokens: 184000, output_tokens: 22500, cost_usd_micros: 690000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:access-matrix', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 162000, output_tokens: 19400, cost_usd_micros: 605000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:org-lifecycle', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 131000, output_tokens: 16800, cost_usd_micros: 498000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:breaking-migration', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 198000, output_tokens: 24100, cost_usd_micros: 741000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:live-views', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 124000, output_tokens: 17200, cost_usd_micros: 481000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:operations-triage', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 176000, output_tokens: 21300, cost_usd_micros: 659000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:inherited-node-repair', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 141000, output_tokens: 18600, cost_usd_micros: 541000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  { baseline_id: 'ref:gpt-6.3-astra:pack-release-lifecycle', model_id: 'gpt-6.3-astra', model_label: 'gpt-6.3-astra', model_family: 'OpenAI', checkpoint: '', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 136000, output_tokens: 15900, cost_usd_micros: 502000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 frontier reference' },
  // Claude Sonnet 4.6 (15/28 = 53.6%)
  { baseline_id: 'ref:claude-sonnet-4.6:composite-apps', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 7500, passed_trials: 3, total_trials: 4, input_tokens: 196000, output_tokens: 25400, cost_usd_micros: 969000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:access-matrix', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 172000, output_tokens: 21800, cost_usd_micros: 843000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:org-lifecycle', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 139000, output_tokens: 18200, cost_usd_micros: 690000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:breaking-migration', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 204000, output_tokens: 26100, cost_usd_micros: 1003500, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:live-views', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 128000, output_tokens: 19100, cost_usd_micros: 670500, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:operations-triage', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 182000, output_tokens: 22700, cost_usd_micros: 886500, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:inherited-node-repair', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 146000, output_tokens: 17900, cost_usd_micros: 706500, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  { baseline_id: 'ref:claude-sonnet-4.6:pack-release-lifecycle', model_id: 'claude-sonnet-4.6', model_label: 'Claude Sonnet 4.6', model_family: 'Anthropic', checkpoint: '', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 141000, output_tokens: 16800, cost_usd_micros: 675000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 reference baseline' },
  // DeepSeek-V4.1-Flash (15/28 = 53.6%)
  { baseline_id: 'ref:deepseek-v4.1-flash:composite-apps', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 212000, output_tokens: 28400, cost_usd_micros: 146000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:access-matrix', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 188000, output_tokens: 24100, cost_usd_micros: 127000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:org-lifecycle', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 149000, output_tokens: 19500, cost_usd_micros: 102000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:breaking-migration', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 226000, output_tokens: 31200, cost_usd_micros: 158000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:live-views', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 137000, output_tokens: 20300, cost_usd_micros: 99000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:operations-triage', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 195000, output_tokens: 25900, cost_usd_micros: 134000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:inherited-node-repair', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 6667, passed_trials: 2, total_trials: 3, input_tokens: 154000, output_tokens: 21100, cost_usd_micros: 107000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  { baseline_id: 'ref:deepseek-v4.1-flash:pack-release-lifecycle', model_id: 'deepseek-v4.1-flash', model_label: 'DeepSeek-V4.1-Flash', model_family: 'DeepSeek', checkpoint: '', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 148000, output_tokens: 18900, cost_usd_micros: 100000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 open-weights flash reference' },
  // Qwen4-35B-A3B RL checkpoint (12/28 = 42.9%)
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:composite-apps', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 192000, output_tokens: 24800, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:access-matrix', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 176000, output_tokens: 22100, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:org-lifecycle', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 141000, output_tokens: 17400, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:breaking-migration', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 208000, output_tokens: 27200, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:live-views', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 134000, output_tokens: 18200, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:operations-triage', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 184000, output_tokens: 23600, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:inherited-node-repair', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 146000, output_tokens: 19100, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  { baseline_id: 'ref:qwen4-35b-a3b-rl-s200:pack-release-lifecycle', model_id: 'qwen4-35b-a3b-rl-s200', model_label: 'Qwen4-35B-A3B (RL ckpt)', model_family: 'Qwen', checkpoint: 'rl-step-200', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 142000, output_tokens: 17900, cost_usd_micros: 0, recorded_at: '2026-12-16T00:00:00Z', notes: 'Local RL checkpoint step 200' },
  // Mistral nomochonk-small (10/28 = 35.7%)
  { baseline_id: 'ref:mistral-nomochonk-small:composite-apps', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 178000, output_tokens: 21900, cost_usd_micros: 76000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:access-matrix', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 164000, output_tokens: 19800, cost_usd_micros: 69000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:org-lifecycle', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 132000, output_tokens: 16500, cost_usd_micros: 56000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:breaking-migration', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 189000, output_tokens: 23400, cost_usd_micros: 81000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:live-views', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 121000, output_tokens: 16100, cost_usd_micros: 53000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:operations-triage', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 5000, passed_trials: 2, total_trials: 4, input_tokens: 171000, output_tokens: 21200, cost_usd_micros: 73000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:inherited-node-repair', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 138000, output_tokens: 17300, cost_usd_micros: 59000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  { baseline_id: 'ref:mistral-nomochonk-small:pack-release-lifecycle', model_id: 'mistral-nomochonk-small', model_label: 'Mistral nomochonk-small', model_family: 'Mistral', checkpoint: '', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 134000, output_tokens: 16200, cost_usd_micros: 56000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral small baseline' },
  // Stock Qwen4-35B-A3B (8/28 = 28.6%)
  { baseline_id: 'ref:qwen4-35b-a3b:composite-apps', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 204000, output_tokens: 29100, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:access-matrix', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 182000, output_tokens: 25400, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:org-lifecycle', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 146000, output_tokens: 19200, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:breaking-migration', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 216000, output_tokens: 30800, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:live-views', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 139000, output_tokens: 19700, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:operations-triage', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 191000, output_tokens: 26500, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:inherited-node-repair', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 152000, output_tokens: 20800, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  { baseline_id: 'ref:qwen4-35b-a3b:pack-release-lifecycle', model_id: 'qwen4-35b-a3b', model_label: 'Qwen4-35B-A3B', model_family: 'Qwen', checkpoint: 'base', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 148000, output_tokens: 19500, cost_usd_micros: 0, recorded_at: '2026-12-15T00:00:00Z', notes: 'Stock Qwen4-35B-A3B base' },
  // Mistral nomochonk-nano (6/28 = 21.4%)
  { baseline_id: 'ref:mistral-nomochonk-nano:composite-apps', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'composite-apps', suite_category: 'composite-apps', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 168000, output_tokens: 20400, cost_usd_micros: 24000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:access-matrix', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'access-matrix', suite_category: 'access-matrix', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 154000, output_tokens: 18200, cost_usd_micros: 22000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:org-lifecycle', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'org-lifecycle', suite_category: 'org-lifecycle', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 124000, output_tokens: 15100, cost_usd_micros: 18000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:breaking-migration', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'breaking-migration', suite_category: 'breaking-migration', split: 'validation', pass_rate_bp: 0, passed_trials: 0, total_trials: 4, input_tokens: 176000, output_tokens: 21800, cost_usd_micros: 25000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:live-views', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'live-views', suite_category: 'live-views', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 115000, output_tokens: 14900, cost_usd_micros: 17000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:operations-triage', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'operations-triage', suite_category: 'operations-triage', split: 'validation', pass_rate_bp: 2500, passed_trials: 1, total_trials: 4, input_tokens: 162000, output_tokens: 19600, cost_usd_micros: 23000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:inherited-node-repair', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'inherited-node-repair', suite_category: 'inherited-node-repair', split: 'validation', pass_rate_bp: 3333, passed_trials: 1, total_trials: 3, input_tokens: 129000, output_tokens: 16100, cost_usd_micros: 19000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
  { baseline_id: 'ref:mistral-nomochonk-nano:pack-release-lifecycle', model_id: 'mistral-nomochonk-nano', model_label: 'Mistral nomochonk-nano', model_family: 'Mistral', checkpoint: '', suite_id: 'pack-release-lifecycle', suite_category: 'pack-release-lifecycle', split: 'validation', pass_rate_bp: 0, passed_trials: 0, total_trials: 3, input_tokens: 126000, output_tokens: 14800, cost_usd_micros: 18000, recorded_at: '2026-12-15T00:00:00Z', notes: 'val28 Mistral nano baseline' },
]

export function normalizeSuiteSlug(raw) {
  return String(raw ?? '')
    .trim()
    .toLowerCase()
    .replace(/^gents[/:_-]+/, '')
    .replace(/[_\s/]+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-|-$/g, '')
}

export function normalizeSuiteCategory(definitionId, tags = []) {
  if (Array.isArray(tags)) {
    for (const tag of tags) {
      if (typeof tag === 'string' && tag.toLowerCase().startsWith('suite:')) {
        const slug = normalizeSuiteSlug(tag.slice(6))
        if (slug) return slug
      }
    }
  }
  const normalized = normalizeSuiteSlug(definitionId)
  if (BENCH_SUITE_IDS.has(normalized)) return normalized
  for (const id of BENCH_SUITE_IDS) {
    if (normalized.endsWith(`-${id}`)) return id
  }
  return normalized || 'unknown'
}

export function formatPassRate(bp) {
  if (typeof bp !== 'number' || !Number.isFinite(bp)) return '—'
  return `${(bp / 100).toFixed(1)}%`
}

export function formatCompactNumber(value) {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—'
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`
  return String(Math.round(value))
}

export function formatTokens(inputTokens, outputTokens) {
  const hasIn = typeof inputTokens === 'number' && Number.isFinite(inputTokens)
  const hasOut = typeof outputTokens === 'number' && Number.isFinite(outputTokens)
  if (!hasIn && !hasOut) return '—'
  const total = (hasIn ? inputTokens : 0) + (hasOut ? outputTokens : 0)
  return `${formatCompactNumber(total)} tok`
}

export function formatCostUsd(micros) {
  if (typeof micros !== 'number' || !Number.isFinite(micros)) return '—'
  if (micros === 0) return 'local'
  const usd = micros / 1_000_000
  if (usd < 0.01) return `$${usd.toFixed(4)}`
  return `$${usd.toFixed(2)}`
}

export function formatDurationSecs(secs) {
  if (typeof secs !== 'number' || !Number.isFinite(secs) || secs < 0) return '—'
  const whole = Math.floor(secs)
  const mins = Math.floor(whole / 60)
  const rem = whole % 60
  return mins > 0 ? `${mins}m ${rem}s` : `${rem}s`
}

export function formatTimestamp(iso) {
  if (!iso || typeof iso !== 'string') return '—'
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return d.toISOString().replace('T', ' ').slice(0, 16) + 'Z'
}

export function formatExecutionClass(execClass) {
  if (!execClass || typeof execClass !== 'object') {
    return { key: 'unknown', label: 'Unknown', variant: 'outline' }
  }
  if (execClass.kind === 'pooled') {
    return { key: 'pooled', label: 'Pooled', variant: 'success' }
  }
  if (execClass.kind === 'isolated') {
    return { key: 'isolated', label: 'Isolated', variant: 'secondary' }
  }
  if (execClass.kind === 'multi_node') {
    const nodes = Number.isInteger(execClass.nodes) ? execClass.nodes : 2
    return { key: 'multi_node', label: `Multi-Node (${nodes})`, variant: 'purple' }
  }
  return { key: String(execClass.kind ?? 'unknown'), label: String(execClass.kind ?? 'Unknown'), variant: 'outline' }
}

export function runStatusBadge(status) {
  switch (status) {
    case 'running':
      return { label: 'Running', variant: 'brand' }
    case 'completed':
      return { label: 'Completed', variant: 'success' }
    case 'cancelled':
      return { label: 'Cancelled', variant: 'yellow' }
    case 'failed':
      return { label: 'Failed', variant: 'destructive' }
    case 'invalidated':
      return { label: 'Invalidated', variant: 'outline' }
    default:
      return { label: String(status ?? 'unknown'), variant: 'outline' }
  }
}

export function classifyVerdictOutcome(kind, providerReason) {
  switch (kind) {
    case 'passed':
    case 'pass':
      return 'pass'
    case 'model_acceptance':
    case 'deadline':
    case 'tool':
    case 'runtime':
    case 'skipped_prerequisite':
    case 'fail':
      return 'fail'
    case 'provider':
      if (providerReason === 'rejected') return 'fail'
      if (providerReason === 'unavailable') return 'not_evidence'
      return 'unknown'
    case 'infrastructure':
    case 'not_evidence':
      return 'not_evidence'
    case 'inconclusive':
    case 'grader':
    case 'unknown':
    default:
      return 'unknown'
  }
}

export function slotClassBadge(slotClass) {
  switch (slotClass) {
    case 'running':
      return { label: 'Active', variant: 'brand' }
    case 'pass':
      return { label: 'Pass', variant: 'success' }
    case 'fail':
      return { label: 'Fail', variant: 'destructive' }
    case 'not_evidence':
      return { label: 'Not Evidence', variant: 'yellow' }
    case 'abandoned':
      return { label: 'Abandoned', variant: 'outline' }
    case 'unknown':
      return { label: 'Unknown', variant: 'secondary' }
    case 'planned':
      return { label: 'Planned', variant: 'outline' }
    default:
      return { label: String(slotClass ?? 'unknown'), variant: 'outline' }
  }
}

export function heatmapTone(bp) {
  if (typeof bp !== 'number' || !Number.isFinite(bp)) return 'empty'
  if (bp >= 6500) return 'high'
  if (bp >= 4000) return 'mid'
  if (bp > 0) return 'low'
  return 'zero'
}

export function prettyJson(value, maxChars = 16000) {
  if (value === undefined || value === null) return ''
  let text
  try {
    text = typeof value === 'string' ? value : JSON.stringify(value, null, 2)
  } catch {
    text = String(value)
  }
  if (text.length > maxChars) return `${text.slice(0, maxChars)}\n… (truncated)`
  return text
}

export function buildScorecardModel({
  nodeBaselines = [],
  liveRuns = [],
  catalogDefinitions = [],
  referenceBaselines = REFERENCE_BASELINES,
  sourceFilter = 'all',
  splitFilter = 'validation',
  search = '',
} = {}) {
  const defTagsById = new Map()
  const suiteLabels = new Map(BENCH_SUITES.map((s) => [s.id, { ...s }]))

  for (const def of catalogDefinitions ?? []) {
    if (!def?.definition_id) continue
    defTagsById.set(def.definition_id, def.tags ?? [])
    const slug = normalizeSuiteCategory(def.definition_id, def.tags)
    if (!suiteLabels.has(slug)) {
      suiteLabels.set(slug, {
        id: slug,
        label: def.title || def.definition_id,
        shortLabel: slug.length > 16 ? `${slug.slice(0, 15)}…` : slug,
        cases: def.case_count ?? 0,
      })
    }
  }

  // Merge reference baselines with node-stored BenchBaseline docs keyed by (model_id, checkpoint, suite_category, split).
  const baselineRowsByKey = new Map()
  const baselineKey = (row, cat) =>
    `${row.model_id}@${String(row.checkpoint ?? '').trim()}::${cat}::${row.split || 'validation'}`
  for (const row of referenceBaselines ?? []) {
    if (!row?.model_id || !row?.suite_category) continue
    if (splitFilter !== 'all' && (row.split || 'validation') !== splitFilter) continue
    const cat = normalizeSuiteCategory(row.suite_category || row.suite_id)
    baselineRowsByKey.set(baselineKey(row, cat), { ...row, suite_category: cat, origin: 'reference' })
  }
  for (const row of nodeBaselines ?? []) {
    if (!row?.model_id) continue
    if (splitFilter !== 'all' && (row.split || 'validation') !== splitFilter) continue
    const cat = normalizeSuiteCategory(row.suite_category || row.suite_id)
    if (!suiteLabels.has(cat)) {
      suiteLabels.set(cat, { id: cat, label: cat, shortLabel: cat, cases: row.total_trials ?? 0 })
    }
    baselineRowsByKey.set(baselineKey(row, cat), { ...row, suite_category: cat, origin: 'baseline' })
  }

  const models = new Map()
  const ensureModel = (key, meta) => {
    if (!models.has(key)) {
      models.set(key, {
        key,
        modelId: meta.modelId,
        label: meta.label,
        family: meta.family || '',
        checkpoint: meta.checkpoint || '',
        source: meta.source, // 'live' | 'baseline' | 'reference'
        profileId: meta.profileId || '',
        cells: new Map(),
      })
    }
    const entry = models.get(key)
    if (meta.source === 'baseline' && entry.source === 'reference') entry.source = 'baseline'
    return entry
  }

  if (sourceFilter !== 'live') {
    for (const row of baselineRowsByKey.values()) {
      const ckpt = String(row.checkpoint ?? '').trim()
      const model = ensureModel(`base:${row.model_id}@${ckpt}`, {
        modelId: row.model_id,
        label: row.model_label || (ckpt ? `${row.model_id} (${ckpt})` : row.model_id),
        family: row.model_family || '',
        checkpoint: ckpt,
        source: row.origin,
      })
      model.cells.set(row.suite_category, {
        suiteCategory: row.suite_category,
        passRateBp: typeof row.pass_rate_bp === 'number' ? row.pass_rate_bp : null,
        passedTrials: Number.isFinite(row.passed_trials) ? row.passed_trials : 0,
        totalTrials: Number.isFinite(row.total_trials) ? row.total_trials : 0,
        trialsKnown: true,
        inputTokens: typeof row.input_tokens === 'number' ? row.input_tokens : null,
        outputTokens: typeof row.output_tokens === 'number' ? row.output_tokens : null,
        costUsdMicros: typeof row.cost_usd_micros === 'number' ? row.cost_usd_micros : null,
        runIds: [],
        source: row.origin,
        recordedAt: row.recorded_at || '',
        notes: row.notes || '',
      })
    }
  }

  if (sourceFilter !== 'baselines') {
    // Track highest comparability_version per (modelKey, suite_category) so incompatible suite versions never average together.
    const latestVersionByBucket = new Map()
    for (const run of liveRuns ?? []) {
      if (!run || run.status !== 'completed') continue
      if (splitFilter !== 'all' && (run.split || 'validation') !== splitFilter) continue
      const tags = defTagsById.get(run.definition_id) ?? []
      const cat = normalizeSuiteCategory(run.definition_id, tags)
      const version = Number.isInteger(run.comparability_version) ? run.comparability_version : 0
      for (const cell of Array.isArray(run.cells) ? run.cells : []) {
        const modelName = cell.model_name || cell.label || cell.inference_profile_id || cell.cell_id
        const bucket = `live:${cell.inference_profile_id || modelName}::${cat}`
        const prev = latestVersionByBucket.get(bucket)
        if (prev === undefined || version > prev) latestVersionByBucket.set(bucket, version)
      }
    }
    for (const run of liveRuns ?? []) {
      if (!run || run.status !== 'completed') continue
      if (splitFilter !== 'all' && (run.split || 'validation') !== splitFilter) continue
      const tags = defTagsById.get(run.definition_id) ?? []
      const cat = normalizeSuiteCategory(run.definition_id, tags)
      const version = Number.isInteger(run.comparability_version) ? run.comparability_version : 0
      if (!suiteLabels.has(cat)) {
        suiteLabels.set(cat, {
          id: cat,
          label: run.definition_title || run.definition_id,
          shortLabel: cat.length > 16 ? `${cat.slice(0, 15)}…` : cat,
          cases: run.slots?.planned ?? 0,
        })
      }
      const runCells = Array.isArray(run.cells) ? run.cells : []
      for (const cell of runCells) {
        const singleCell = runCells.length === 1
        const scoredSlots = singleCell ? (run.slots?.scored ?? 0) : 0
        if (typeof cell.headline_bp !== 'number' && scoredSlots === 0) continue
        const modelName = cell.model_name || cell.label || cell.inference_profile_id || cell.cell_id
        const modelKey = `live:${cell.inference_profile_id || modelName}`
        if (version < (latestVersionByBucket.get(`${modelKey}::${cat}`) ?? 0)) continue
        const model = ensureModel(modelKey, {
          modelId: modelName,
          label: cell.label && cell.label !== modelName ? `${modelName} (${cell.label})` : modelName,
          family: 'Connected Node',
          checkpoint: '',
          source: 'live',
          profileId: cell.inference_profile_id || '',
        })
        const existing = model.cells.get(cat) ?? {
          suiteCategory: cat,
          bpSum: 0,
          bpCount: 0,
          passedTrials: 0,
          totalTrials: 0,
          trialsKnown: true,
          inputTokens: 0,
          outputTokens: 0,
          hasTokens: false,
          costUsdMicros: null,
          runIds: [],
          source: 'live',
          recordedAt: run.created_at || '',
          notes: '',
        }
        if (singleCell && scoredSlots > 0) {
          existing.passedTrials += run.slots?.passed ?? 0
          existing.totalTrials += scoredSlots
        } else if (!singleCell) {
          existing.trialsKnown = false
        }
        if (typeof cell.headline_bp === 'number') {
          existing.bpSum += cell.headline_bp
          existing.bpCount += 1
        }
        if (typeof cell.input_tokens === 'number') {
          existing.inputTokens += cell.input_tokens
          existing.hasTokens = true
        }
        if (typeof cell.output_tokens === 'number') {
          existing.outputTokens += cell.output_tokens
          existing.hasTokens = true
        }
        if (!existing.runIds.includes(run.run_id)) existing.runIds.push(run.run_id)
        if ((run.created_at || '') > (existing.recordedAt || '')) existing.recordedAt = run.created_at || ''
        model.cells.set(cat, existing)
      }
    }
  }

  const orderedSuites = [
    ...BENCH_SUITES.map((s) => suiteLabels.get(s.id)),
    ...Array.from(suiteLabels.values()).filter((s) => !BENCH_SUITE_IDS.has(s.id)).sort((a, b) => a.id.localeCompare(b.id)),
  ]

  const needle = String(search ?? '').trim().toLowerCase()
  const rows = []
  for (const model of models.values()) {
    if (
      needle &&
      !model.label.toLowerCase().includes(needle) &&
      !model.modelId.toLowerCase().includes(needle) &&
      !model.family.toLowerCase().includes(needle) &&
      !model.checkpoint.toLowerCase().includes(needle)
    ) {
      continue
    }
    const resolvedCells = {}
    let totalPassed = 0
    let totalTrials = 0
    let bpWeightedSum = 0
    let bpWeightedCount = 0
    let totalIn = 0
    let totalOut = 0
    let hasTokens = false
    let totalCost = 0
    let hasCost = false
    const allRunIds = []

    for (const [cat, raw] of model.cells.entries()) {
      let passRateBp = raw.passRateBp ?? null
      if (raw.source === 'live') {
        if (raw.bpCount > 0) {
          passRateBp = Math.round(raw.bpSum / raw.bpCount)
        } else if (raw.totalTrials > 0) {
          passRateBp = Math.round((raw.passedTrials / raw.totalTrials) * 10000)
        }
      }
      const inTok = raw.source === 'live' ? (raw.hasTokens ? raw.inputTokens : null) : raw.inputTokens
      const outTok = raw.source === 'live' ? (raw.hasTokens ? raw.outputTokens : null) : raw.outputTokens
      const cell = {
        suiteCategory: cat,
        passRateBp,
        passedTrials: raw.passedTrials,
        totalTrials: raw.totalTrials,
        trialsKnown: raw.trialsKnown !== false,
        inputTokens: inTok,
        outputTokens: outTok,
        costUsdMicros: raw.costUsdMicros ?? null,
        runIds: raw.runIds ?? [],
        source: raw.source,
        recordedAt: raw.recordedAt || '',
        notes: raw.notes || '',
      }
      resolvedCells[cat] = cell
      totalPassed += cell.passedTrials
      totalTrials += cell.totalTrials
      if (typeof cell.passRateBp === 'number') {
        const weight = cell.totalTrials > 0 ? cell.totalTrials : 1
        bpWeightedSum += cell.passRateBp * weight
        bpWeightedCount += weight
      }
      if (typeof inTok === 'number') {
        totalIn += inTok
        hasTokens = true
      }
      if (typeof outTok === 'number') {
        totalOut += outTok
        hasTokens = true
      }
      if (typeof cell.costUsdMicros === 'number') {
        totalCost += cell.costUsdMicros
        hasCost = true
      }
      for (const runId of cell.runIds) {
        if (!allRunIds.includes(runId)) allRunIds.push(runId)
      }
    }

    const overallBp =
      totalTrials > 0 && model.source !== 'live'
        ? Math.round((totalPassed / totalTrials) * 10000)
        : bpWeightedCount > 0
          ? Math.round(bpWeightedSum / bpWeightedCount)
          : null

    rows.push({
      key: model.key,
      modelId: model.modelId,
      label: model.label,
      family: model.family,
      checkpoint: model.checkpoint,
      source: model.source,
      profileId: model.profileId,
      overallBp,
      passedTrials: totalPassed,
      totalTrials,
      inputTokens: hasTokens ? totalIn : null,
      outputTokens: hasTokens ? totalOut : null,
      costUsdMicros: hasCost ? totalCost : null,
      runIds: allRunIds,
      cells: resolvedCells,
    })
  }

  rows.sort((a, b) => {
    const aLive = a.source === 'live' ? 0 : 1
    const bLive = b.source === 'live' ? 0 : 1
    const bpDiff = (b.overallBp ?? -1) - (a.overallBp ?? -1)
    if (bpDiff !== 0) return bpDiff
    if (aLive !== bLive) return aLive - bLive
    return a.label.localeCompare(b.label)
  })

  const frontierRow = rows.find((r) => typeof r.overallBp === 'number') ?? null
  const activeRunsCount = (liveRuns ?? []).filter((r) => r.active || r.status === 'running').length
  const completedRunsCount = (liveRuns ?? []).filter((r) => r.status === 'completed').length

  const chartData = rows
    .filter((r) => typeof r.overallBp === 'number')
    .slice(0, 10)
    .map((r) => ({
      model: r.label.length > 22 ? `${r.label.slice(0, 21)}…` : r.label,
      passRate: Number((r.overallBp / 100).toFixed(1)),
    }))

  return {
    suites: orderedSuites,
    rows,
    chartData,
    stats: {
      frontierLabel: frontierRow ? frontierRow.label : '—',
      frontierBp: frontierRow?.overallBp ?? null,
      liveRunsTotal: (liveRuns ?? []).length,
      completedRunsCount,
      activeRunsCount,
      installedSuites: (catalogDefinitions ?? []).length,
      nodeBaselineCount: (nodeBaselines ?? []).length,
    },
  }
}

export function filterCatalogDefinitions(definitions = [], { search = '', split = 'all', executionClass = 'all' } = {}) {
  const needle = String(search ?? '').trim().toLowerCase()
  const out = []
  for (const def of definitions ?? []) {
    if (!def) continue
    const defMatches =
      !needle ||
      String(def.definition_id ?? '').toLowerCase().includes(needle) ||
      String(def.title ?? '').toLowerCase().includes(needle) ||
      (def.tags ?? []).some((t) => String(t).toLowerCase().includes(needle))

    const cases = (def.cases ?? []).filter((c) => {
      if (split !== 'all' && c.split !== split) return false
      if (executionClass !== 'all' && c.execution_class?.kind !== executionClass) return false
      if (!needle || defMatches) return true
      if (String(c.case_id ?? '').toLowerCase().includes(needle)) return true
      return (c.stage_previews ?? []).some(
        (s) =>
          String(s.stage_id ?? '').toLowerCase().includes(needle) ||
          String(s.preview ?? '').toLowerCase().includes(needle),
      )
    })

    if (cases.length === 0 && (split !== 'all' || executionClass !== 'all' || !defMatches)) continue
    out.push({ ...def, filteredCases: cases })
  }
  return out
}

export function slugifyCellId(raw, index) {
  const base = String(raw ?? '')
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^-+|-+$/g, '')
  return base || `cell-${index + 1}`
}

export function validateAndBuildLaunch({
  mode = 'single_case',
  nodeDid = '',
  definitions = [],
  profiles = [],
  selectedProfileIds = [],
  selectedDefinitionId = '',
  selectedCaseId = '',
  selectedCaseIds = [],
  selectedSuiteIds = [],
  split = 'validation',
  scope = 'auto',
  trialsPerCase = 1,
  concurrency = 1,
  seedBase = 0,
  batchId = '',
} = {}) {
  if (!nodeDid) return { ok: false, error: 'Select a connected runtime node before launching.' }
  if (!['auto', 'pooled', 'isolated'].includes(scope)) {
    return { ok: false, error: `Unsupported scope ${scope}. Choose auto, pooled, or isolated.` }
  }
  if (!['validation', 'train'].includes(split)) {
    return { ok: false, error: `Split ${split} is not launchable from Bench; choose validation or train.` }
  }
  const trials = Number(trialsPerCase)
  if (!Number.isInteger(trials) || trials < 1 || trials > 50) {
    return { ok: false, error: 'Trials per case must be a whole number between 1 and 50.' }
  }
  const conc = Number(concurrency)
  if (!Number.isInteger(conc) || conc < 1 || conc > 16) {
    return { ok: false, error: 'Concurrency must be a whole number between 1 and 16.' }
  }
  const seed = Number(seedBase)
  if (!Number.isInteger(seed)) {
    return { ok: false, error: 'Seed base must be an integer.' }
  }

  const profileMap = new Map((profiles ?? []).map((p) => [p.profile_id, p]))
  const chosenProfiles = []
  const seenProfileIds = new Set()
  for (const id of selectedProfileIds ?? []) {
    if (seenProfileIds.has(id)) continue
    const profile = profileMap.get(id)
    if (!profile) return { ok: false, error: `Inference profile ${id} was not found on this node.` }
    if (!profile.enabled) return { ok: false, error: `Inference profile ${profile.display_name || id} is disabled.` }
    if (profile.uses_node_oauth && (profile.oauth_accounts_ready ?? 0) < 1) {
      return {
        ok: false,
        error: `OAuth profile ${profile.display_name || id} has no ready subscription accounts on this node.`,
      }
    }
    seenProfileIds.add(id)
    chosenProfiles.push(profile)
  }
  if (chosenProfiles.length === 0) {
    return { ok: false, error: 'Select at least one enabled inference profile.' }
  }

  const usesNodeOauth = chosenProfiles.some((p) => Boolean(p.uses_node_oauth))
  const usedCellIds = new Set()
  const cells = chosenProfiles.map((profile, idx) => {
    let cellId = slugifyCellId(profile.profile_id, idx)
    while (usedCellIds.has(cellId)) cellId = `${cellId}-${idx + 1}`
    usedCellIds.add(cellId)
    return {
      cell_id: cellId,
      label: profile.display_name || profile.model_name || profile.profile_id,
      inference_profile_id: profile.profile_id,
    }
  })

  const defMap = new Map((definitions ?? []).map((d) => [d.definition_id, d]))
  const topologyKey = (def) =>
    def?.execution_class?.kind === 'multi_node'
      ? `multi_node:${def.execution_class.nodes ?? 2}`
      : 'single_node'

  if (mode === 'batch') {
    const suiteIds = Array.from(new Set(selectedSuiteIds ?? [])).filter(Boolean)
    if (suiteIds.length === 0) {
      return { ok: false, error: 'Select at least one suite for a multi-suite batch launch.' }
    }
    const runs = []
    let expectedTopology = null
    for (const defId of suiteIds) {
      const def = defMap.get(defId)
      if (!def) return { ok: false, error: `Suite ${defId} was not found in the node catalog.` }
      if (def.host_bash) {
        return {
          ok: false,
          error: `Suite ${defId} requires host_bash, which is refused over HTTP; deselect it or run via CLI.`,
        }
      }
      const topo = topologyKey(def)
      if (expectedTopology === null) {
        expectedTopology = topo
      } else if (topo !== expectedTopology) {
        return {
          ok: false,
          error: 'Batch launches require all selected suites to share the same node topology (do not mix single-node and multi-node suites).',
        }
      }
      if (def.execution_class?.kind === 'multi_node' && scope === 'pooled') {
        return {
          ok: false,
          error: `Multi-node suite ${defId} cannot run with scope "pooled"; choose "auto" or "isolated".`,
        }
      }
      const matchingCases = (def.cases ?? []).filter((c) => c.split === split)
      if (matchingCases.length === 0) {
        return { ok: false, error: `Suite ${defId} has no ${split} cases to run.` }
      }
      runs.push({
        node_did: nodeDid,
        definition_id: defId,
        split,
        cells,
        scope,
        trials_per_case: trials,
        concurrency: conc,
        seed_base: seed,
        allow_node_oauth: usesNodeOauth,
        allow_host_bash: false,
      })
    }
    const resolvedBatchId =
      batchId || `bench-batch-${Date.now().toString(36)}`
    return {
      ok: true,
      kind: 'batch',
      usesNodeOauth,
      request: {
        batch_id: resolvedBatchId,
        runs,
      },
    }
  }

  const def = defMap.get(selectedDefinitionId)
  if (!def) return { ok: false, error: 'Select an eval suite before launching.' }
  if (def.host_bash) {
    return {
      ok: false,
      error: `Suite ${def.definition_id} requires host_bash, which is refused over HTTP; run it from the CLI.`,
    }
  }
  if (def.execution_class?.kind === 'multi_node' && scope === 'pooled') {
    return {
      ok: false,
      error: `Multi-node suite ${def.definition_id} cannot run with scope "pooled"; choose "auto" or "isolated".`,
    }
  }

  let caseIds
  let effectiveSplit = split
  if (mode === 'single_case') {
    if (!selectedCaseId) return { ok: false, error: 'Select a case to run.' }
    const found = (def.cases ?? []).find((c) => c.case_id === selectedCaseId)
    if (!found) return { ok: false, error: `Case ${selectedCaseId} was not found in ${def.definition_id}.` }
    if (found.split === 'held_out') {
      return { ok: false, error: 'held_out cases cannot be launched from Desktop.' }
    }
    effectiveSplit = found.split === 'train' ? 'train' : 'validation'
    caseIds = [found.case_id]
  } else if (mode === 'selected_cases') {
    const picked = Array.from(new Set(selectedCaseIds ?? [])).filter(Boolean)
    if (picked.length === 0) return { ok: false, error: 'Select at least one case to run.' }
    const splitsFound = new Set()
    for (const cid of picked) {
      const found = (def.cases ?? []).find((c) => c.case_id === cid)
      if (!found) return { ok: false, error: `Case ${cid} was not found in ${def.definition_id}.` }
      if (found.split === 'held_out') {
        return { ok: false, error: `Case ${cid} belongs to held_out and cannot be launched.` }
      }
      splitsFound.add(found.split)
    }
    if (splitsFound.size > 1) {
      return { ok: false, error: 'Selected cases span multiple splits; select cases from a single split.' }
    }
    effectiveSplit = splitsFound.has('train') ? 'train' : 'validation'
    caseIds = picked
  } else {
    const matching = (def.cases ?? []).filter((c) => c.split === split)
    if (matching.length === 0) {
      return { ok: false, error: `Suite ${def.definition_id} has no ${split} cases.` }
    }
  }

  const request = {
    node_did: nodeDid,
    definition_id: def.definition_id,
    split: effectiveSplit,
    ...(caseIds ? { case_ids: caseIds } : {}),
    cells,
    scope,
    trials_per_case: trials,
    concurrency: conc,
    seed_base: seed,
    allow_node_oauth: usesNodeOauth,
    allow_host_bash: false,
  }
  return { ok: true, kind: 'single', usesNodeOauth, request }
}

export function normalizeStreamEvent(raw) {
  if (!raw || typeof raw !== 'object') return { type: 'unknown', detail: null, message: '' }
  const eventType = raw.event || raw.kind || raw.type
  if (eventType === 'snapshot') {
    const payload = raw.detail ?? raw.data ?? raw.snapshot ?? raw.value ?? null
    return { type: 'snapshot', detail: payload, message: '' }
  }
  if (eventType === 'complete') {
    return { type: 'complete', detail: raw.detail?.run_id ? raw.detail : raw.data?.run_id ? raw.data : null, message: '' }
  }
  if (eventType === 'reconnecting') {
    const delayMs = typeof raw.delay_ms === 'number' ? raw.delay_ms : raw.data?.delay_ms
    const note = typeof delayMs === 'number' ? `Reconnecting stream in ${Math.max(1, Math.round(delayMs / 1000))}s…` : 'Reconnecting stream…'
    return { type: 'reconnecting', detail: null, message: note }
  }
  if (eventType === 'expired' || eventType === 'timeout' || eventType === 'revoked' || eventType === 'error') {
    const data = raw.data && typeof raw.data === 'object' ? raw.data : raw
    const message = data.error || data.message || data.reason || `Stream ${eventType}`
    return { type: eventType, detail: null, message: String(message) }
  }
  if (typeof raw.run_id === 'string' && typeof raw.status === 'string') {
    return { type: 'snapshot', detail: raw, message: '' }
  }
  return { type: 'unknown', detail: null, message: '' }
}

export function mergeRunSlots(detail, listItem) {
  const report = detail?.view?.report ?? null
  const evidenceByTrial = detail?.view?.trials && typeof detail.view.trials === 'object' ? detail.view.trials : {}
  const progressSlots = detail?.progress?.slots && typeof detail.progress.slots === 'object' ? detail.progress.slots : {}

  const cellLabelById = new Map()
  for (const cell of listItem?.cells ?? []) {
    cellLabelById.set(cell.cell_id, cell.model_name || cell.label || cell.cell_id)
  }
  for (const cell of report?.cells ?? []) {
    if (!cellLabelById.has(cell.cell_id)) cellLabelById.set(cell.cell_id, cell.label || cell.cell_id)
  }

  const slotMap = new Map()

  for (const cell of report?.cells ?? []) {
    const cellLabel = cellLabelById.get(cell.cell_id) || cell.label || cell.cell_id
    for (const slot of cell.slots ?? []) {
      const key = `${cell.cell_id}::${slot.case_id}::${slot.trial_index}`
      const latest = slot.latest ?? null
      const trialId = latest?.trial_id ?? null
      const evidence = trialId ? evidenceByTrial[trialId] ?? null : null
      const failedVerdicts = (slot.verdicts ?? []).filter((v) => {
        const cls = classifyVerdictOutcome(v.kind, v.provider_reason)
        return cls === 'fail' || cls === 'not_evidence'
      })
      slotMap.set(key, {
        key,
        cell_id: cell.cell_id,
        cell_label: cellLabel,
        case_id: slot.case_id,
        trial_index: slot.trial_index,
        attempt: latest?.attempt ?? slot.attempts ?? 0,
        trial_id: trialId,
        session_id: latest?.session_id ?? null,
        status: slot.class || 'planned',
        active: false,
        stage_id: null,
        score_bp: typeof slot.score_bp === 'number' ? slot.score_bp : null,
        input_tokens: latest?.usage?.input_tokens ?? evidence?.live?.input_tokens ?? null,
        output_tokens: latest?.usage?.output_tokens ?? evidence?.live?.output_tokens ?? null,
        elapsed_secs: evidence?.live?.elapsed_secs ?? null,
        model_turns: evidence?.live?.model_turns ?? null,
        tool_calls: evidence?.live?.tool_calls ?? null,
        failed_tool_calls: evidence?.live?.failed_tool_calls ?? null,
        last_tool: evidence?.live?.last_tool?.tool_name ?? null,
        verdict_count: (slot.verdicts ?? []).length,
        unmet_count: failedVerdicts.length,
        home_hint: latest?.home_hint ?? null,
      })
    }
  }

  const runIsActive = detail ? detail.active !== false : Boolean(listItem?.active)
  if (runIsActive) {
    for (const [slotKey, inflight] of Object.entries(progressSlots)) {
      if (!inflight || typeof inflight !== 'object') continue
      const key = `${inflight.cell_id}::${inflight.case_id}::${inflight.trial_index}`
      const existing = slotMap.get(key)
      const live = inflight.live ?? null
      const cellLabel = cellLabelById.get(inflight.cell_id) || inflight.cell_id
      const nextAttempt = inflight.attempt ?? existing?.attempt ?? 1
      const sameAttempt = existing && existing.attempt === nextAttempt
      // `progress.slots` is keyed by the in-flight attempt's `trial_id` (`gents-eval/src/runner/progress.rs`).
      const trialId = inflight.trial_id || slotKey || (sameAttempt ? existing.trial_id : null)
      slotMap.set(key, {
        key,
        cell_id: inflight.cell_id,
        cell_label: cellLabel,
        case_id: inflight.case_id,
        trial_index: inflight.trial_index ?? 0,
        attempt: nextAttempt,
        trial_id: trialId,
        session_id: sameAttempt ? (existing.session_id ?? null) : null,
        status: 'running',
        active: true,
        stage_id: inflight.stage_id ?? null,
        score_bp: sameAttempt ? (existing.score_bp ?? null) : null,
        input_tokens: live?.input_tokens ?? (sameAttempt ? existing.input_tokens : null) ?? null,
        output_tokens: live?.output_tokens ?? (sameAttempt ? existing.output_tokens : null) ?? null,
        elapsed_secs: live?.elapsed_secs ?? (sameAttempt ? existing.elapsed_secs : null) ?? null,
        model_turns: live?.model_turns ?? (sameAttempt ? existing.model_turns : null) ?? null,
        tool_calls: live?.tool_calls ?? (sameAttempt ? existing.tool_calls : null) ?? null,
        failed_tool_calls: live?.failed_tool_calls ?? (sameAttempt ? existing.failed_tool_calls : null) ?? null,
        last_tool: live?.last_tool?.tool_name ?? (sameAttempt ? existing.last_tool : null) ?? null,
        verdict_count: sameAttempt ? (existing.verdict_count ?? 0) : 0,
        unmet_count: sameAttempt ? (existing.unmet_count ?? 0) : 0,
        home_hint: sameAttempt ? (existing.home_hint ?? null) : null,
      })
    }
  }

  const rows = Array.from(slotMap.values()).sort((a, b) => {
    const rank = (row) => {
      if (row.active) return 0
      if (row.status === 'fail') return 1
      if (row.status === 'not_evidence') return 2
      if (row.status === 'planned') return 3
      if (row.status === 'pass') return 4
      return 5
    }
    const r = rank(a) - rank(b)
    if (r !== 0) return r
    const c = String(a.case_id ?? '').localeCompare(String(b.case_id ?? ''))
    if (c !== 0) return c
    const cellCmp = String(a.cell_id ?? '').localeCompare(String(b.cell_id ?? ''))
    if (cellCmp !== 0) return cellCmp
    return (a.trial_index ?? 0) - (b.trial_index ?? 0)
  })

  const counts = {
    planned: rows.length || listItem?.slots?.planned || 0,
    active: rows.filter((r) => r.active).length,
    passed: rows.filter((r) => !r.active && r.status === 'pass').length,
    failed: rows.filter((r) => !r.active && r.status === 'fail').length,
    not_evidence: rows.filter((r) => !r.active && r.status === 'not_evidence').length,
    open: rows.filter((r) => !r.active && r.status === 'planned').length,
    other: rows.filter((r) => !r.active && (r.status === 'abandoned' || r.status === 'unknown')).length,
  }
  if (rows.length === 0 && listItem?.slots) {
    counts.passed = listItem.slots.passed ?? 0
    counts.failed = listItem.slots.failed ?? 0
    counts.not_evidence = listItem.slots.not_evidence ?? 0
    counts.open = listItem.slots.open ?? 0
    counts.other = (listItem.slots.abandoned ?? 0) + (listItem.slots.unknown ?? 0)
  }

  let totalIn = 0
  let totalOut = 0
  let hasTokens = false
  for (const row of rows) {
    if (typeof row.input_tokens === 'number') {
      totalIn += row.input_tokens
      hasTokens = true
    }
    if (typeof row.output_tokens === 'number') {
      totalOut += row.output_tokens
      hasTokens = true
    }
  }
  if (!hasTokens && listItem?.cells) {
    for (const cell of listItem.cells) {
      if (typeof cell.input_tokens === 'number') {
        totalIn += cell.input_tokens
        hasTokens = true
      }
      if (typeof cell.output_tokens === 'number') {
        totalOut += cell.output_tokens
        hasTokens = true
      }
    }
  }

  return {
    rows,
    counts,
    tokens: {
      input: hasTokens ? totalIn : null,
      output: hasTokens ? totalOut : null,
    },
  }
}

export function filterTrialRows(rows = [], filter = 'all') {
  switch (filter) {
    case 'active':
      return rows.filter((r) => r.active)
    case 'failed':
      return rows.filter((r) => !r.active && r.status === 'fail')
    case 'passed':
      return rows.filter((r) => !r.active && r.status === 'pass')
    case 'not_evidence':
      return rows.filter((r) => !r.active && r.status === 'not_evidence')
    default:
      return rows
  }
}

export function hasEvalPort(ctx) {
  const api = ctx?.eval
  return Boolean(
    api &&
      typeof api.catalog === 'function' &&
      typeof api.listRuns === 'function' &&
      typeof api.runDetail === 'function',
  )
}

export function supportsNativeTrialTabs(ctx) {
  return typeof ctx?.eval?.openTrialTab === 'function'
}

export async function openTrialTabWithFallback(ctx, target, onInlineFallback) {
  const api = ctx?.eval
  if (api && typeof api.openTrialTab === 'function') {
    try {
      const result = await api.openTrialTab(target)
      const opened =
        result === true ||
        result === undefined ||
        (typeof result === 'object' && result !== null && result.opened !== false)
      if (opened) return { via: 'tab', opened: true }
    } catch {
      // Fall through to inline inspector when native tab open is unavailable.
    }
  }
  if (typeof onInlineFallback === 'function') onInlineFallback(target)
  return { via: 'inline', opened: true }
}

export async function openActiveTrialTabsWithFallback(ctx, targets, onInlineFallback) {
  const valid = (targets ?? []).filter((t) => t?.run_id && t?.trial_id)
  if (valid.length === 0) return { via: 'none', count: 0 }
  const api = ctx?.eval
  if (api && typeof api.openTrialTabs === 'function') {
    try {
      const result = await api.openTrialTabs(valid)
      const openedCount =
        typeof result === 'number'
          ? result
          : Array.isArray(result)
            ? result.length
            : result === true || result === undefined
              ? valid.length
              : typeof result === 'object' && result !== null && typeof result.opened === 'number'
                ? result.opened
                : 0
      if (openedCount > 0) return { via: 'tabs', count: openedCount }
    } catch {
      // Fall back to inline inspector if batch tab open is unavailable.
    }
    if (typeof onInlineFallback === 'function') onInlineFallback(valid[0])
    return { via: 'inline', count: 1 }
  }
  if (api && typeof api.openTrialTab === 'function') {
    let opened = 0
    for (const target of valid) {
      try {
        const res = await api.openTrialTab(target)
        if (res === true || res === undefined || (typeof res === 'object' && res !== null && res.opened !== false)) {
          opened += 1
        }
      } catch {
        break
      }
    }
    if (opened > 0) return { via: 'tabs', count: opened }
  }
  if (typeof onInlineFallback === 'function') onInlineFallback(valid[0])
  return { via: 'inline', count: 1 }
}

export async function loadBaselinesFromNode(ctx, expectedNodeDid) {
  if (!ctx?.data || typeof ctx.data.call !== 'function') return []
  const node = expectedNodeDid || ctx.shell?.selectedDeployment?.()?.nodeDid || ''
  if (!node) return []
  const rows = []
  let offset = 0
  for (;;) {
    const res = await ctx.data.call(
      BASELINES_SURFACE,
      LIST_BASELINES_TOOL,
      { fields: BASELINE_FIELDS, offset, limit: 500 },
      ctx.data.supportsExpectedNode ? node : undefined,
    )
    if (ctx.shell?.selectedDeployment?.()?.nodeDid && ctx.shell.selectedDeployment().nodeDid !== node) {
      throw new Error('The selected runtime changed while loading Bench baselines.')
    }
    if (res?.kind !== 'query' || !Array.isArray(res.output?.results)) {
      throw new Error('BenchBaseline results are unavailable.')
    }
    rows.push(...res.output.results)
    if (res.output.next_offset == null) return rows
    if (!Number.isInteger(res.output.next_offset) || res.output.next_offset <= offset || res.output.next_offset > 50000) {
      throw new Error('BenchBaseline pagination did not advance safely.')
    }
    offset = res.output.next_offset
  }
}

export async function upsertBaselineOnNode(ctx, record, expectedNodeDid) {
  if (!ctx?.data || typeof ctx.data.call !== 'function') {
    throw new Error('Data access is unavailable for saving BenchBaseline records.')
  }
  const node = expectedNodeDid || ctx.shell?.selectedDeployment?.()?.nodeDid || ''
  if (!node) throw new Error('Select a connected runtime node before saving a baseline.')
  const passed = Number(record.passed_trials)
  const total = Number(record.total_trials)
  if (!String(record.model_id ?? '').trim()) throw new Error('Model ID is required.')
  if (!String(record.suite_category ?? '').trim()) throw new Error('Suite category is required.')
  if (!Number.isInteger(total) || total < 1) throw new Error('Total trials must be at least 1.')
  if (!Number.isInteger(passed) || passed < 0 || passed > total) {
    throw new Error('Passed trials must be between 0 and total trials.')
  }
  const category = normalizeSuiteCategory(record.suite_category || record.suite_id)
  const modelId = String(record.model_id).trim()
  const checkpoint = String(record.checkpoint ?? '').trim()
  const baselineId =
    String(record.baseline_id ?? '').trim() ||
    `baseline:${modelId}${checkpoint ? `@${checkpoint}` : ''}:${category}`
  const passRateBp =
    record.pass_rate_bp !== undefined && record.pass_rate_bp !== null
      ? Number(record.pass_rate_bp)
      : Math.round((passed / total) * 10000)
  if (!Number.isInteger(passRateBp) || passRateBp < 0 || passRateBp > 10000) {
    throw new Error('pass_rate_bp must be a whole number between 0 and 10000.')
  }
  for (const [field, label] of [
    ['input_tokens', 'Input tokens'],
    ['output_tokens', 'Output tokens'],
    ['cost_usd_micros', 'Cost'],
  ]) {
    if (record[field] !== undefined && record[field] !== null) {
      if (!Number.isInteger(record[field]) || record[field] < 0) {
        throw new Error(`${label} must be a non-negative whole number.`)
      }
    }
  }
  const payload = {
    baseline_id: baselineId,
    model_id: modelId,
    model_label: String(record.model_label ?? '').trim() || modelId,
    model_family: String(record.model_family ?? '').trim() || 'Custom',
    checkpoint,
    suite_id: String(record.suite_id ?? '').trim() || category,
    suite_category: category,
    split: String(record.split ?? 'validation').trim() || 'validation',
    pass_rate_bp: passRateBp,
    passed_trials: passed,
    total_trials: total,
    ...(Number.isInteger(record.input_tokens) ? { input_tokens: record.input_tokens } : {}),
    ...(Number.isInteger(record.output_tokens) ? { output_tokens: record.output_tokens } : {}),
    ...(Number.isInteger(record.cost_usd_micros) ? { cost_usd_micros: record.cost_usd_micros } : {}),
    recorded_at: String(record.recorded_at ?? '').trim() || new Date().toISOString(),
    notes: String(record.notes ?? '').trim(),
  }
  const res = await ctx.data.call(
    BASELINES_SURFACE,
    UPSERT_BASELINE_TOOL,
    payload,
    ctx.data.supportsExpectedNode ? node : undefined,
  )
  if (ctx.shell?.selectedDeployment?.()?.nodeDid && ctx.shell.selectedDeployment().nodeDid !== node) {
    throw new Error('The selected runtime changed while saving the baseline.')
  }
  return { payload, receipt: res }
}

export async function seedReferenceBaselines(ctx, expectedNodeDid, baselines = REFERENCE_BASELINES) {
  let saved = 0
  for (const row of baselines) {
    await upsertBaselineOnNode(ctx, row, expectedNodeDid)
    saved += 1
  }
  return saved
}

// ---- view ----

function ExecutionClassBadge({ execClass }) {
  const info = formatExecutionClass(execClass)
  return jsx(Badge, { variant: info.variant, children: info.label })
}

function ProfileBadges({ profile }) {
  return jsxs('span', {
    className: 'bench-chip-row',
    children: [
      profile.uses_node_oauth
        ? jsx(Badge, {
            variant: (profile.oauth_accounts_ready ?? 0) > 0 ? 'purple' : 'destructive',
            children: `OAuth (${profile.oauth_accounts_ready ?? 0} ready)`,
          })
        : profile.auth_kind
          ? jsx(Badge, { variant: 'outline', children: profile.auth_kind })
          : null,
      profile.provider_kind ? jsx(Badge, { variant: 'secondary', children: profile.provider_kind }) : null,
      !profile.enabled ? jsx(Badge, { variant: 'destructive', children: 'Disabled' }) : null,
    ],
  })
}

function BaselineEditorCard({ ctx, nodeDid, onSaved, onCancel }) {
  const [modelId, setModelId] = useState('')
  const [modelLabel, setModelLabel] = useState('')
  const [modelFamily, setModelFamily] = useState('Custom')
  const [checkpoint, setCheckpoint] = useState('')
  const [suiteCategory, setSuiteCategory] = useState(BENCH_SUITES[0].id)
  const [passedTrials, setPassedTrials] = useState('2')
  const [totalTrials, setTotalTrials] = useState('4')
  const [inputTokens, setInputTokens] = useState('')
  const [outputTokens, setOutputTokens] = useState('')
  const [costUsd, setCostUsd] = useState('')
  const [notes, setNotes] = useState('')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  const save = async () => {
    setSaving(true)
    setError('')
    try {
      const parseNonNegInt = (raw, label) => {
        if (!raw.trim()) return undefined
        const num = Number(raw)
        if (!Number.isInteger(num) || num < 0) throw new Error(`${label} must be a non-negative integer.`)
        return num
      }
      const parsedIn = parseNonNegInt(inputTokens, 'Input tokens')
      const parsedOut = parseNonNegInt(outputTokens, 'Output tokens')
      let parsedCost
      if (costUsd.trim()) {
        const usd = Number(costUsd)
        if (!Number.isFinite(usd) || usd < 0) throw new Error('Cost (USD) must be a non-negative number.')
        parsedCost = Math.round(usd * 1_000_000)
      }
      await upsertBaselineOnNode(
        ctx,
        {
          model_id: modelId,
          model_label: modelLabel || modelId,
          model_family: modelFamily,
          checkpoint,
          suite_id: suiteCategory,
          suite_category: suiteCategory,
          split: 'validation',
          passed_trials: Number.parseInt(passedTrials, 10),
          total_trials: Number.parseInt(totalTrials, 10),
          ...(parsedIn !== undefined ? { input_tokens: parsedIn } : {}),
          ...(parsedOut !== undefined ? { output_tokens: parsedOut } : {}),
          ...(parsedCost !== undefined ? { cost_usd_micros: parsedCost } : {}),
          notes,
        },
        nodeDid,
      )
      toast.success('Saved BenchBaseline record to node')
      onSaved()
    } catch (err) {
      setError(String(err?.message ?? err))
    } finally {
      setSaving(false)
    }
  }

  return jsxs(Card, {
    children: [
      jsxs(CardHeader, {
        children: [
          jsx(CardTitle, { children: 'Record BenchBaseline' }),
          jsx(CardDescription, {
            children: 'Store a reference model or RL checkpoint score in DefraDB alongside live runs.',
          }),
        ],
      }),
      jsxs(CardContent, {
        children: [
          error ? jsx('div', { role: 'alert', className: 'bench-banner bench-banner-error', children: error }) : null,
          jsxs('div', {
            className: 'bench-form-grid',
            children: [
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Model ID',
                  jsx(Input, {
                    value: modelId,
                    onChange: (e) => setModelId(e.target.value),
                    placeholder: 'e.g. qwen4-35b-a3b-rl-s400',
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Display Label',
                  jsx(Input, {
                    value: modelLabel,
                    onChange: (e) => setModelLabel(e.target.value),
                    placeholder: 'e.g. Qwen4 RL Step 400',
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Model Family',
                  jsx(Input, {
                    value: modelFamily,
                    onChange: (e) => setModelFamily(e.target.value),
                    placeholder: 'Qwen / OpenAI / Anthropic',
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Checkpoint (optional)',
                  jsx(Input, {
                    value: checkpoint,
                    onChange: (e) => setCheckpoint(e.target.value),
                    placeholder: 'rl-step-400',
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Suite Category',
                  jsx(Select, {
                    label: 'Suite Category',
                    value: suiteCategory,
                    onChange: setSuiteCategory,
                    options: BENCH_SUITES.map((s) => ({ value: s.id, label: s.label })),
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Passed Trials',
                  jsx(Input, { type: 'number', value: passedTrials, onChange: (e) => setPassedTrials(e.target.value) }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Total Trials',
                  jsx(Input, { type: 'number', value: totalTrials, onChange: (e) => setTotalTrials(e.target.value) }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Input Tokens',
                  jsx(Input, {
                    type: 'number',
                    value: inputTokens,
                    onChange: (e) => setInputTokens(e.target.value),
                    placeholder: 'optional',
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Output Tokens',
                  jsx(Input, {
                    type: 'number',
                    value: outputTokens,
                    onChange: (e) => setOutputTokens(e.target.value),
                    placeholder: 'optional',
                  }),
                ],
              }),
              jsxs('label', {
                className: 'bench-field',
                children: [
                  'Cost (USD)',
                  jsx(Input, {
                    type: 'number',
                    value: costUsd,
                    onChange: (e) => setCostUsd(e.target.value),
                    placeholder: '0 for local',
                  }),
                ],
              }),
            ],
          }),
          jsxs('label', {
            className: 'bench-field',
            style: { marginTop: 10 },
            children: [
              'Notes',
              jsx(Textarea, {
                rows: 2,
                value: notes,
                onChange: (e) => setNotes(e.target.value),
                placeholder: 'Optional checkpoint or evaluation context',
              }),
            ],
          }),
          jsxs('div', {
            className: 'bench-toolbar-group',
            style: { marginTop: 12 },
            children: [
              jsx(Button, { size: 'sm', variant: 'brand', disabled: saving, onClick: () => void save(), children: saving ? 'Saving…' : 'Save Baseline' }),
              jsx(Button, { size: 'sm', variant: 'outline', disabled: saving, onClick: onCancel, children: 'Cancel' }),
            ],
          }),
        ],
      }),
    ],
  })
}

function ScorecardView({
  ctx,
  nodeDid,
  scorecard,
  sourceFilter,
  setSourceFilter,
  search,
  setSearch,
  selectedCell,
  onSelectCell,
  onFilterToRuns,
  onOpenLauncherForSuite,
  onBaselinesChanged,
}) {
  const [showAddForm, setShowAddForm] = useState(false)
  const [seeding, setSeeding] = useState(false)

  const seedAll = async () => {
    setSeeding(true)
    try {
      const count = await seedReferenceBaselines(ctx, nodeDid, REFERENCE_BASELINES)
      toast.success(`Seeded ${count} BenchBaseline reference rows to this node`)
      onBaselinesChanged()
    } catch (err) {
      toast.error(String(err?.message ?? err))
    } finally {
      setSeeding(false)
    }
  }

  return jsxs('div', {
    className: 'bench-detail-panel',
    children: [
      jsxs(Grid, {
        minWidth: 180,
        children: [
          jsx(Stat, {
            label: 'Top Scorecard Pass Rate',
            value: formatPassRate(scorecard.stats.frontierBp),
            delta: scorecard.stats.frontierLabel,
            tone: 'good',
          }),
          jsx(Stat, {
            label: 'Live Node Runs',
            value: scorecard.stats.liveRunsTotal,
            delta: `${scorecard.stats.completedRunsCount} completed · ${scorecard.stats.activeRunsCount} active`,
            tone: scorecard.stats.activeRunsCount > 0 ? 'good' : 'neutral',
          }),
          jsx(Stat, {
            label: 'Installed Eval Suites',
            value: scorecard.stats.installedSuites,
            delta: `${scorecard.suites.length} matrix columns`,
            tone: 'neutral',
          }),
          jsx(Stat, {
            label: 'Node BenchBaseline Docs',
            value: scorecard.stats.nodeBaselineCount,
            delta: scorecard.stats.nodeBaselineCount > 0 ? 'Synced on node' : 'Using built-in ref',
            tone: 'neutral',
          }),
        ],
      }),

      jsxs('div', {
        className: 'bench-toolbar',
        children: [
          jsx('div', {
            className: 'bench-chip-row',
            children: [
              ['all', 'All Models'],
              ['live', 'Live Node Runs'],
              ['baselines', 'Baselines Only'],
            ].map(([val, label]) =>
              jsx(
                'button',
                {
                  type: 'button',
                  className: `bench-pill ${sourceFilter === val ? 'bench-pill-active' : ''}`,
                  onClick: () => setSourceFilter(val),
                  children: label,
                },
                val,
              ),
            ),
          }),
          jsxs('div', {
            className: 'bench-toolbar-group',
            children: [
              jsx(Input, {
                value: search,
                onChange: (e) => setSearch(e.target.value),
                placeholder: 'Filter models or checkpoints…',
              }),
              jsx(Button, {
                size: 'sm',
                variant: 'outline',
                disabled: !nodeDid || seeding,
                onClick: () => void seedAll(),
                children: seeding ? 'Seeding…' : 'Seed Baselines to Node',
              }),
              jsx(Button, {
                size: 'sm',
                variant: 'secondary',
                disabled: !nodeDid,
                onClick: () => setShowAddForm((prev) => !prev),
                children: showAddForm ? 'Hide Form' : 'Record Baseline',
              }),
            ],
          }),
        ],
      }),

      showAddForm
        ? jsx(BaselineEditorCard, {
            ctx,
            nodeDid,
            onSaved: () => {
              setShowAddForm(false)
              onBaselinesChanged()
            },
            onCancel: () => setShowAddForm(false),
          })
        : null,

      scorecard.rows.length === 0
        ? jsx(EmptyState, {
            title: 'No matching models',
            message: 'Adjust the source filter or run a benchmark on the connected node.',
          })
        : jsx('div', {
            className: 'bench-heatmap-wrap',
            children: jsxs('table', {
              className: 'bench-heatmap',
              children: [
                jsx('thead', {
                  children: jsxs('tr', {
                    children: [
                      jsx('th', { className: 'bench-col-model', children: 'Model / Checkpoint' }),
                      jsx('th', { children: 'Overall' }),
                      ...scorecard.suites.map((suite) =>
                        jsx('th', { title: suite.label, children: suite.shortLabel || suite.label }, suite.id),
                      ),
                    ],
                  }),
                }),
                jsx('tbody', {
                  children: scorecard.rows.map((row) =>
                    jsxs(
                      'tr',
                      {
                        children: [
                          jsxs('td', {
                            className: 'bench-col-model',
                            children: [
                              jsxs('div', {
                                className: 'bench-model-name',
                                children: [
                                  jsx('span', { children: row.label }),
                                  row.source === 'live'
                                    ? jsx(Badge, { variant: 'brand', children: 'LIVE' })
                                    : row.source === 'baseline'
                                      ? jsx(Badge, { variant: 'success', children: 'NODE' })
                                      : jsx(Badge, { variant: 'outline', children: 'REF' }),
                                  row.checkpoint
                                    ? jsx(Badge, { variant: 'purple', children: row.checkpoint })
                                    : null,
                                ],
                              }),
                              jsxs('div', {
                                className: 'bench-model-sub',
                                children: [
                                  row.family ? jsx('span', { children: row.family }) : null,
                                  jsx('span', { children: `${row.passedTrials}/${row.totalTrials} passed` }),
                                  jsx('span', { children: formatTokens(row.inputTokens, row.outputTokens) }),
                                  row.costUsdMicros !== null
                                    ? jsx('span', { children: formatCostUsd(row.costUsdMicros) })
                                    : null,
                                ],
                              }),
                            ],
                          }),
                          jsx('td', {
                            children: (() => {
                              const tone = heatmapTone(row.overallBp)
                              const isSelected = selectedCell?.modelKey === row.key && !selectedCell?.suiteCategory
                              const pct = typeof row.overallBp === 'number' ? Math.min(100, Math.max(0, row.overallBp / 100)) : 0
                              return jsxs('button', {
                                type: 'button',
                                className: `bench-cell-btn bench-cell-${tone} ${isSelected ? 'bench-cell-selected' : ''}`,
                                onClick: () =>
                                  onSelectCell({
                                    modelKey: row.key,
                                    modelLabel: row.label,
                                    modelId: row.modelId,
                                    profileId: row.profileId,
                                    source: row.source,
                                    suiteCategory: '',
                                    suiteLabel: 'All Suites',
                                    cell: {
                                      passRateBp: row.overallBp,
                                      passedTrials: row.passedTrials,
                                      totalTrials: row.totalTrials,
                                      inputTokens: row.inputTokens,
                                      outputTokens: row.outputTokens,
                                      costUsdMicros: row.costUsdMicros,
                                      runIds: row.runIds,
                                    },
                                  }),
                                children: [
                                  jsx('span', { className: 'bench-cell-rate', children: formatPassRate(row.overallBp) }),
                                  jsx('span', {
                                    className: 'bench-cell-meta',
                                    children: `${row.passedTrials}/${row.totalTrials} · ${formatCostUsd(row.costUsdMicros)}`,
                                  }),
                                  jsx('div', {
                                    className: 'bench-cell-bar',
                                    children: jsx('div', { className: 'bench-cell-bar-fill', style: { width: `${pct}%` } }),
                                  }),
                                ],
                              })
                            })(),
                          }),
                          ...scorecard.suites.map((suite) => {
                            const cell = row.cells[suite.id] ?? null
                            const tone = heatmapTone(cell?.passRateBp ?? null)
                            const isSelected =
                              selectedCell?.modelKey === row.key && selectedCell?.suiteCategory === suite.id
                            const pct =
                              typeof cell?.passRateBp === 'number'
                                ? Math.min(100, Math.max(0, cell.passRateBp / 100))
                                : 0
                            return jsx(
                              'td',
                              {
                                children: jsxs('button', {
                                  type: 'button',
                                  className: `bench-cell-btn bench-cell-${tone} ${isSelected ? 'bench-cell-selected' : ''}`,
                                  onClick: () =>
                                    onSelectCell({
                                      modelKey: row.key,
                                      modelLabel: row.label,
                                      modelId: row.modelId,
                                      profileId: row.profileId,
                                      source: row.source,
                                      suiteCategory: suite.id,
                                      suiteLabel: suite.label,
                                      cell,
                                    }),
                                  children: [
                                    jsx('span', {
                                      className: 'bench-cell-rate',
                                      children: cell ? formatPassRate(cell.passRateBp) : '—',
                                    }),
                                    jsx('span', {
                                      className: 'bench-cell-meta',
                                      children: cell
                                        ? `${cell.trialsKnown ? `${cell.passedTrials}/${cell.totalTrials}` : `${cell.runIds.length} run(s)`} · ${formatTokens(cell.inputTokens, cell.outputTokens)}`
                                        : 'no data',
                                    }),
                                    jsx('div', {
                                      className: 'bench-cell-bar',
                                      children: jsx('div', {
                                        className: 'bench-cell-bar-fill',
                                        style: { width: `${pct}%` },
                                      }),
                                    }),
                                  ],
                                }),
                              },
                              suite.id,
                            )
                          }),
                        ],
                      },
                      row.key,
                    ),
                  ),
                }),
              ],
            }),
          }),

      selectedCell
        ? jsxs(Card, {
            children: [
              jsxs(CardHeader, {
                children: [
                  jsxs(CardTitle, {
                    children: [`${selectedCell.modelLabel} — ${selectedCell.suiteLabel}`],
                  }),
                  jsx(CardDescription, {
                    children: selectedCell.cell
                      ? `Pass rate ${formatPassRate(selectedCell.cell.passRateBp)} (${selectedCell.cell.passedTrials}/${selectedCell.cell.totalTrials} trials) · ${formatTokens(selectedCell.cell.inputTokens, selectedCell.cell.outputTokens)} · ${formatCostUsd(selectedCell.cell.costUsdMicros)}`
                      : 'No recorded trials for this model and suite yet.',
                  }),
                ],
              }),
              jsxs(CardContent, {
                children: [
                  jsxs('div', {
                    className: 'bench-toolbar-group',
                    children: [
                      selectedCell.cell?.runIds?.length
                        ? jsx(Button, {
                            size: 'sm',
                            variant: 'brand',
                            onClick: () =>
                              onFilterToRuns({
                                suiteCategory: selectedCell.suiteCategory,
                                modelLabel: selectedCell.modelLabel,
                                runIds: selectedCell.cell.runIds,
                              }),
                            children: `Filter ${selectedCell.cell.runIds.length} Matching Run(s)`,
                          })
                        : jsx(Button, {
                            size: 'sm',
                            variant: 'outline',
                            onClick: () =>
                              onFilterToRuns({
                                suiteCategory: selectedCell.suiteCategory,
                                modelLabel: '',
                                runIds: [],
                              }),
                            children: 'Filter Live Runs by Suite',
                          }),
                      selectedCell.suiteCategory
                        ? jsx(Button, {
                            size: 'sm',
                            variant: 'secondary',
                            onClick: () => onOpenLauncherForSuite(selectedCell.suiteCategory, selectedCell.profileId),
                            children: `Launch ${selectedCell.suiteLabel}`,
                          })
                        : null,
                      jsx(Button, {
                        size: 'sm',
                        variant: 'ghost',
                        onClick: () => onSelectCell(null),
                        children: 'Clear Selection',
                      }),
                    ],
                  }),
                ],
              }),
            ],
          })
        : null,

      scorecard.chartData.length > 0
        ? jsx(BarChart, {
            title: 'Overall Pass Rate by Model (%)',
            data: scorecard.chartData,
            x: 'model',
            y: 'passRate',
            height: 220,
          })
        : null,
    ],
  })
}

function CaseInspectorPanel({
  ctx,
  nodeDid,
  selectedDef,
  selectedCasePreview,
  profiles,
  defaultProfileId,
  onQuickLaunchSingleCase,
  onAddToLauncher,
}) {
  const [detail, setDetail] = useState(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [launching, setLaunching] = useState(false)
  const [quickProfileId, setQuickProfileId] = useState(defaultProfileId || '')
  const [oauthConfirmed, setOauthConfirmed] = useState(false)
  const reqGen = useRef(0)

  const definitionId = selectedDef?.definition_id ?? ''
  const caseId = selectedCasePreview?.case_id ?? ''

  useEffect(() => {
    setQuickProfileId(defaultProfileId || '')
    setOauthConfirmed(false)
  }, [defaultProfileId, nodeDid])

  useEffect(() => {
    setOauthConfirmed(false)
  }, [quickProfileId, definitionId, caseId])

  useEffect(() => {
    const mine = ++reqGen.current
    setDetail(null)
    setError('')
    if (!definitionId || !caseId || !hasEvalPort(ctx)) {
      setLoading(false)
      return
    }
    setLoading(true)
    void (async () => {
      try {
        const res = await ctx.eval.caseDetail(definitionId, caseId)
        if (mine !== reqGen.current) return
        setDetail(res)
      } catch (err) {
        if (mine !== reqGen.current) return
        setError(String(err?.message ?? err))
        setDetail(null)
      } finally {
        if (mine === reqGen.current) setLoading(false)
      }
    })()
  }, [ctx, definitionId, caseId, nodeDid])

  if (!selectedDef || !selectedCasePreview) {
    return jsx(EmptyState, {
      title: 'Pick any case to inspect',
      message: 'Select a case on the left to read its exact outcome prompt, fixtures, continuations, and check criteria.',
    })
  }

  const enabledProfiles = (profiles ?? []).filter((p) => p.enabled)
  const nonOauthDefault = enabledProfiles.find((p) => !p.uses_node_oauth) ?? null
  const chosenProfile = enabledProfiles.find((p) => p.profile_id === quickProfileId) ?? nonOauthDefault ?? enabledProfiles[0] ?? null

  const runOneAndWatch = async () => {
    if (!chosenProfile) {
      toast.error('No enabled inference profile is configured on this node.')
      return
    }
    if (chosenProfile.uses_node_oauth && !oauthConfirmed) {
      setOauthConfirmed(true)
      toast.info('OAuth subscription profile selected. Click "Confirm OAuth & Run" to proceed.')
      return
    }
    setLaunching(true)
    try {
      await onQuickLaunchSingleCase(selectedDef, selectedCasePreview, chosenProfile)
      setOauthConfirmed(false)
    } finally {
      setLaunching(false)
    }
  }

  return jsxs('div', {
    className: 'bench-detail-panel',
    children: [
      jsxs(Card, {
        children: [
          jsxs(CardHeader, {
            children: [
              jsxs('div', {
                className: 'bench-toolbar',
                children: [
                  jsxs('div', {
                    children: [
                      jsx(CardTitle, {
                        children: jsxs('span', {
                          className: 'bench-mono',
                          children: [selectedDef.definition_id, ' / ', selectedCasePreview.case_id],
                        }),
                      }),
                      jsx(CardDescription, {
                        children: selectedDef.title || 'Eval case specification and grading criteria',
                      }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-toolbar-group',
                    children: [
                      enabledProfiles.length > 0
                        ? jsx(Select, {
                            label: 'Quick Run Profile',
                            value: chosenProfile?.profile_id || '',
                            onChange: setQuickProfileId,
                            options: enabledProfiles.map((p) => ({
                              value: p.profile_id,
                              label: `${p.display_name || p.model_name}${p.uses_node_oauth ? ' [OAuth]' : ''}`,
                            })),
                          })
                        : null,
                      jsx(Button, {
                        size: 'sm',
                        variant: 'brand',
                        disabled: launching || selectedDef.host_bash || !chosenProfile,
                        onClick: () => void runOneAndWatch(),
                        children: launching
                          ? 'Launching…'
                          : chosenProfile?.uses_node_oauth && oauthConfirmed
                            ? 'Confirm OAuth & Run'
                            : 'Run 1 Trial & Watch Live',
                      }),
                      jsx(Button, {
                        size: 'sm',
                        variant: 'outline',
                        onClick: () => onAddToLauncher(selectedDef.definition_id, selectedCasePreview.case_id),
                        children: 'Configure in Launcher',
                      }),
                    ],
                  }),
                ],
              }),
            ],
          }),
          jsxs(CardContent, {
            children: [
              selectedDef.host_bash
                ? jsx('div', {
                    className: 'bench-banner bench-banner-warn',
                    style: { marginBottom: 12 },
                    children: 'This suite uses host_bash and cannot be launched over HTTP. Inspect it here or run it from the CLI.',
                  })
                : null,
              jsxs('div', {
                className: 'bench-kv-grid',
                children: [
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Execution Class' }),
                      jsxs('div', {
                        className: 'bench-kv-value',
                        children: [
                          jsx(ExecutionClassBadge, { execClass: detail?.execution_class ?? selectedCasePreview.execution_class }),
                          (detail?.execution_class_reason ?? selectedCasePreview.execution_class_reason)
                            ? jsx('div', {
                                className: 'bench-muted',
                                style: { marginTop: 4 },
                                children: detail?.execution_class_reason ?? selectedCasePreview.execution_class_reason,
                              })
                            : null,
                        ],
                      }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Split & Reducer' }),
                      jsx('div', {
                        className: 'bench-kv-value bench-mono',
                        children: `${detail?.split ?? selectedCasePreview.split} · ${detail?.reducer ?? '—'}`,
                      }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Stages & Checks' }),
                      jsx('div', {
                        className: 'bench-kv-value',
                        children: `${selectedCasePreview.stage_count} stage(s) · ${selectedCasePreview.acceptance_check_count} acceptance · ${selectedCasePreview.development_check_count} dev`,
                      }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Tags' }),
                      jsx('div', {
                        className: 'bench-chip-row',
                        style: { marginTop: 4 },
                        children: (detail?.tags ?? selectedDef.tags ?? []).length
                          ? (detail?.tags ?? selectedDef.tags).map((t) => jsx(Badge, { variant: 'outline', children: t }, t))
                          : jsx('span', { className: 'bench-muted', children: 'none' }),
                      }),
                    ],
                  }),
                ],
              }),
            ],
          }),
        ],
      }),

      loading ? jsx(LoadingState, { label: 'Loading case details…' }) : null,
      error ? jsx(ErrorState, { title: 'Could not load case detail', message: error }) : null,

      detail
        ? jsxs('div', {
            className: 'bench-detail-panel',
            children: [
              detail.goal && Object.keys(detail.goal).length > 0
                ? jsxs(Card, {
                    children: [
                      jsx(CardHeader, { children: jsx(CardTitle, { children: 'Goal Budgets' }) }),
                      jsx(CardContent, {
                        children: jsx('pre', { className: 'bench-code-block', children: prettyJson(detail.goal) }),
                      }),
                    ],
                  })
                : null,

              detail.definition_fixtures != null || detail.case_fixtures != null
                ? jsxs(Card, {
                    children: [
                      jsxs(CardHeader, {
                        children: [
                          jsx(CardTitle, { children: 'Fixtures' }),
                          jsx(CardDescription, {
                            children: 'Exact definition_fixtures and case_fixtures seeded before stage 1.',
                          }),
                        ],
                      }),
                      jsxs(CardContent, {
                        children: [
                          detail.definition_fixtures != null
                            ? jsxs('div', {
                                style: { marginBottom: detail.case_fixtures != null ? 12 : 0 },
                                children: [
                                  jsx('div', { className: 'bench-section-title', style: { marginBottom: 6 }, children: 'definition_fixtures' }),
                                  jsx('pre', {
                                    className: 'bench-code-block',
                                    children: prettyJson(detail.definition_fixtures),
                                  }),
                                ],
                              })
                            : null,
                          detail.case_fixtures != null
                            ? jsxs('div', {
                                children: [
                                  jsx('div', { className: 'bench-section-title', style: { marginBottom: 6 }, children: 'case_fixtures' }),
                                  jsx('pre', {
                                    className: 'bench-code-block',
                                    children: prettyJson(detail.case_fixtures),
                                  }),
                                ],
                              })
                            : null,
                        ],
                      }),
                    ],
                  })
                : null,

              jsxs(Card, {
                children: [
                  jsxs(CardHeader, {
                    children: [
                      jsx(CardTitle, { children: `Stages & Check Criteria (${detail.stages?.length ?? 0})` }),
                      jsx(CardDescription, {
                        children: 'Exact prompts, seeds, continuation loops, and grading assertions in execution order.',
                      }),
                    ],
                  }),
                  jsx(CardContent, {
                    children: jsx('div', {
                      className: 'bench-detail-panel',
                      children: (detail.stages ?? []).map((stage, idx) =>
                        jsxs(
                          'div',
                          {
                            className: 'bench-stage-card',
                            children: [
                              jsxs('div', {
                                className: 'bench-stage-head',
                                children: [
                                  jsxs('div', {
                                    className: 'bench-chip-row',
                                    children: [
                                      jsx(Badge, { variant: 'secondary', children: `Stage ${idx + 1}` }),
                                      jsx('strong', { className: 'bench-mono', children: stage.stage_id }),
                                    ],
                                  }),
                                  jsxs('div', {
                                    className: 'bench-chip-row',
                                    children: [
                                      stage.expect_fire ? jsx(Badge, { variant: 'outline', children: 'expect_fire' }) : null,
                                      stage.settle ? jsx(Badge, { variant: 'outline', children: 'settle' }) : null,
                                      stage.review_previous ? jsx(Badge, { variant: 'outline', children: 'review_previous' }) : null,
                                      stage.deadline_secs != null
                                        ? jsx(Badge, { variant: 'outline', children: `deadline ${stage.deadline_secs}s` })
                                        : null,
                                    ],
                                  }),
                                ],
                              }),

                              stage.prompt
                                ? jsxs('div', {
                                    children: [
                                      jsx('div', { className: 'bench-section-title', style: { marginBottom: 4 }, children: 'Outcome Prompt' }),
                                      jsx('pre', { className: 'bench-code-block', children: stage.prompt }),
                                    ],
                                  })
                                : null,

                              stage.seed
                                ? jsxs('div', {
                                    children: [
                                      jsx('div', {
                                        className: 'bench-section-title',
                                        style: { marginBottom: 4 },
                                        children: `Seed Document (${stage.seed.collection})`,
                                      }),
                                      jsx('pre', { className: 'bench-code-block', children: prettyJson(stage.seed.document) }),
                                    ],
                                  })
                                : null,

                              stage.continuation
                                ? jsxs('div', {
                                    children: [
                                      jsx('div', {
                                        className: 'bench-section-title',
                                        style: { marginBottom: 4 },
                                        children: `Stage Continuation (max ${stage.continuation.max}, until: ${stage.continuation.until})`,
                                      }),
                                      jsx('pre', { className: 'bench-code-block', children: stage.continuation.prompt }),
                                    ],
                                  })
                                : null,

                              jsxs('div', {
                                children: [
                                  jsx('div', {
                                    className: 'bench-section-title',
                                    style: { marginBottom: 6 },
                                    children: `Checks (${stage.checks?.length ?? 0})`,
                                  }),
                                  (stage.checks ?? []).length === 0
                                    ? jsx('div', { className: 'bench-muted', children: 'No assertions on this stage.' })
                                    : jsx('div', {
                                        className: 'bench-check-list',
                                        children: stage.checks.map((chk, cIdx) =>
                                          jsxs(
                                            'div',
                                            {
                                              className: 'bench-check-item',
                                              children: [
                                                jsxs('div', {
                                                  className: 'bench-toolbar',
                                                  children: [
                                                    jsx('strong', { className: 'bench-mono', children: chk.check }),
                                                    jsxs('div', {
                                                      className: 'bench-chip-row',
                                                      children: [
                                                        jsx(Badge, {
                                                          variant: chk.tier === 'acceptance' ? 'brand' : 'secondary',
                                                          children: chk.tier,
                                                        }),
                                                        jsx(Badge, { variant: 'outline', children: `weight ${chk.weight}` }),
                                                      ],
                                                    }),
                                                  ],
                                                }),
                                                chk.params != null
                                                  ? jsx('pre', {
                                                      className: 'bench-code-block',
                                                      children: prettyJson(chk.params, 2000),
                                                    })
                                                  : null,
                                              ],
                                            },
                                            `${stage.stage_id}-${chk.check}-${cIdx}`,
                                          ),
                                        ),
                                      }),
                                ],
                              }),

                              stage.captures?.length
                                ? jsxs('div', {
                                    children: [
                                      jsx('div', { className: 'bench-section-title', style: { marginBottom: 4 }, children: 'Captures' }),
                                      jsx('pre', { className: 'bench-code-block', children: prettyJson(stage.captures, 2000) }),
                                    ],
                                  })
                                : null,
                            ],
                          },
                          stage.stage_id,
                        ),
                      ),
                    }),
                  }),
                ],
              }),
            ],
          })
        : null,
    ],
  })
}

function CatalogView({
  ctx,
  nodeDid,
  catalog,
  selectedDefId,
  selectedCaseId,
  onSelectCase,
  onQuickLaunchSingleCase,
  onAddToLauncher,
  onLaunchSuite,
}) {
  const [search, setSearch] = useState('')
  const [splitFilter, setSplitFilter] = useState('all')
  const [classFilter, setClassFilter] = useState('all')

  const filtered = useMemo(
    () =>
      filterCatalogDefinitions(catalog?.definitions ?? [], {
        search,
        split: splitFilter,
        executionClass: classFilter,
      }),
    [catalog, search, splitFilter, classFilter],
  )

  const selectedDef =
    (catalog?.definitions ?? []).find((d) => d.definition_id === selectedDefId) ?? filtered[0] ?? null
  const selectedCasePreview =
    selectedDef?.cases?.find((c) => c.case_id === selectedCaseId) ??
    filtered.find((d) => d.definition_id === selectedDef?.definition_id)?.filteredCases?.[0] ??
    selectedDef?.cases?.[0] ??
    null

  const defaultProfileId =
    (catalog?.profiles ?? []).find((p) => p.enabled && !p.uses_node_oauth)?.profile_id ?? ''

  if (!hasEvalPort(ctx)) {
    return jsx(EmptyState, {
      title: 'Eval capability unavailable',
      message: 'Connect a Desktop host that enables the "eval" page capability to browse installed EvalDefinitions.',
    })
  }

  return jsxs('div', {
    className: 'bench-split',
    children: [
      jsxs('div', {
        className: 'bench-list-panel',
        children: [
          jsx(Input, {
            value: search,
            onChange: (e) => setSearch(e.target.value),
            placeholder: 'Search suites, cases, prompts…',
          }),
          jsxs('div', {
            className: 'bench-field-row',
            children: [
              jsx(Select, {
                label: 'Split',
                value: splitFilter,
                onChange: setSplitFilter,
                options: [
                  { value: 'all', label: 'All splits' },
                  { value: 'validation', label: 'validation' },
                  { value: 'train', label: 'train' },
                ],
              }),
              jsx(Select, {
                label: 'Execution class',
                value: classFilter,
                onChange: setClassFilter,
                options: [
                  { value: 'all', label: 'All classes' },
                  { value: 'pooled', label: 'Pooled' },
                  { value: 'isolated', label: 'Isolated' },
                  { value: 'multi_node', label: 'Multi-Node' },
                ],
              }),
            ],
          }),
          filtered.length === 0
            ? jsx(EmptyState, {
                title: 'No matching suites',
                message: 'Install an eval suite pack on this node or broaden the search filter.',
              })
            : filtered.map((def) =>
                jsxs(
                  'div',
                  {
                    className: 'bench-suite-card',
                    children: [
                      jsxs('div', {
                        className: 'bench-suite-header',
                        children: [
                          jsxs('div', {
                            children: [
                              jsx('div', { className: 'bench-suite-title', children: def.title || def.definition_id }),
                              jsxs('div', {
                                className: 'bench-suite-meta',
                                children: [
                                  jsx('span', { className: 'bench-mono', children: def.definition_id }),
                                  jsx('span', { children: `${def.filteredCases.length}/${def.case_count} cases` }),
                                  def.held_out_case_count > 0
                                    ? jsx('span', { children: `${def.held_out_case_count} held_out hidden` })
                                    : null,
                                ],
                              }),
                              jsxs('div', {
                                className: 'bench-chip-row',
                                style: { marginTop: 6 },
                                children: [
                                  jsx(ExecutionClassBadge, { execClass: def.execution_class }),
                                  def.host_bash ? jsx(Badge, { variant: 'destructive', children: 'CLI only (host_bash)' }) : null,
                                ],
                              }),
                            ],
                          }),
                          jsx(Button, {
                            size: 'xs',
                            variant: 'outline',
                            disabled: def.host_bash,
                            onClick: () => onLaunchSuite(def.definition_id),
                            children: 'Suite',
                          }),
                        ],
                      }),
                      jsx('div', {
                        className: 'bench-case-list',
                        children: def.filteredCases.map((c) => {
                          const isSelected =
                            selectedDef?.definition_id === def.definition_id &&
                            selectedCasePreview?.case_id === c.case_id
                          return jsxs(
                            'button',
                            {
                              type: 'button',
                              className: `bench-case-item ${isSelected ? 'bench-case-item-active' : ''}`,
                              onClick: () => onSelectCase(def.definition_id, c.case_id),
                              children: [
                                jsxs('div', {
                                  className: 'bench-case-row',
                                  children: [
                                    jsx('span', { className: 'bench-case-id', children: c.case_id }),
                                    jsx(ExecutionClassBadge, { execClass: c.execution_class }),
                                  ],
                                }),
                                c.stage_previews?.[0]?.preview
                                  ? jsx('div', { className: 'bench-case-preview', children: c.stage_previews[0].preview })
                                  : null,
                                jsxs('div', {
                                  className: 'bench-suite-meta',
                                  children: [
                                    jsx('span', { children: c.split }),
                                    jsx('span', { children: `${c.stage_count} stages` }),
                                    jsx('span', { children: `${c.acceptance_check_count} acc` }),
                                  ],
                                }),
                              ],
                            },
                            c.case_id,
                          )
                        }),
                      }),
                    ],
                  },
                  def.definition_id,
                ),
              ),
        ],
      }),
      jsx(CaseInspectorPanel, {
        ctx,
        nodeDid,
        selectedDef,
        selectedCasePreview,
        profiles: catalog?.profiles ?? [],
        defaultProfileId,
        onQuickLaunchSingleCase,
        onAddToLauncher,
      }),
    ],
  })
}

function LauncherDrawer({
  ctx,
  nodeDid,
  catalog,
  draft,
  setDraft,
  onClose,
  onLaunched,
}) {
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')
  const [oauthConfirmed, setOauthConfirmed] = useState(false)

  const definitions = catalog?.definitions ?? []
  const profiles = catalog?.profiles ?? []

  const selectedDef = definitions.find((d) => d.definition_id === draft.selectedDefinitionId) ?? definitions[0] ?? null
  const casesForDef = selectedDef?.cases ?? []

  useEffect(() => {
    setOauthConfirmed(false)
  }, [draft.selectedProfileIds, nodeDid])

  const toggleProfile = (profileId) => {
    setDraft((prev) => {
      const has = prev.selectedProfileIds.includes(profileId)
      const next = has
        ? prev.selectedProfileIds.filter((id) => id !== profileId)
        : [...prev.selectedProfileIds, profileId]
      return { ...prev, selectedProfileIds: next }
    })
  }

  const toggleCase = (caseId) => {
    setDraft((prev) => {
      const has = prev.selectedCaseIds.includes(caseId)
      const next = has
        ? prev.selectedCaseIds.filter((id) => id !== caseId)
        : [...prev.selectedCaseIds, caseId]
      return { ...prev, selectedCaseIds: next }
    })
  }

  const toggleSuite = (defId) => {
    setDraft((prev) => {
      const has = prev.selectedSuiteIds.includes(defId)
      const next = has
        ? prev.selectedSuiteIds.filter((id) => id !== defId)
        : [...prev.selectedSuiteIds, defId]
      return { ...prev, selectedSuiteIds: next }
    })
  }

  const selectAllVal28 = () => {
    const valSuites = definitions
      .filter(
        (d) =>
          !d.host_bash &&
          d.execution_class?.kind !== 'multi_node' &&
          (d.cases ?? []).some((c) => c.split === 'validation'),
      )
      .map((d) => d.definition_id)
    setDraft((prev) => ({ ...prev, mode: 'batch', split: 'validation', selectedSuiteIds: valSuites }))
  }

  const parseDraftInt = (val) => (String(val ?? '').trim() === '' ? Number.NaN : Number(val))

  const preview = useMemo(
    () =>
      validateAndBuildLaunch({
        ...draft,
        trialsPerCase: parseDraftInt(draft.trialsPerCase),
        concurrency: parseDraftInt(draft.concurrency),
        seedBase: parseDraftInt(draft.seedBase),
        nodeDid,
        definitions,
        profiles,
        selectedDefinitionId: selectedDef?.definition_id ?? '',
        batchId: 'preview',
      }),
    [draft, nodeDid, definitions, profiles, selectedDef],
  )

  const launch = async () => {
    setError('')
    const freshBatchId = `bench-batch-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`
    const built = validateAndBuildLaunch({
      ...draft,
      trialsPerCase: parseDraftInt(draft.trialsPerCase),
      concurrency: parseDraftInt(draft.concurrency),
      seedBase: parseDraftInt(draft.seedBase),
      nodeDid,
      definitions,
      profiles,
      selectedDefinitionId: selectedDef?.definition_id ?? '',
      batchId: freshBatchId,
    })
    if (!built.ok) {
      setError(built.error)
      return
    }
    if (built.usesNodeOauth && !oauthConfirmed) {
      setError('Confirm OAuth subscription usage before launching.')
      return
    }
    if (!hasEvalPort(ctx)) {
      setError('Eval capability is unavailable on this host.')
      return
    }
    setSubmitting(true)
    try {
      if (built.kind === 'batch') {
        const receipt = await ctx.eval.launchBatch(built.request)
        const firstRunId = receipt?.runs?.[0]?.run_id ?? ''
        toast.success(`Launched batch ${receipt.batch_id} (${receipt.runs?.length ?? 0} suites)`)
        setOauthConfirmed(false)
        onLaunched(firstRunId)
      } else {
        const receipt = await ctx.eval.launch(built.request)
        toast.success(`Launched run ${receipt.run_id} (${receipt.planned_slots} planned slot(s))`)
        setOauthConfirmed(false)
        onLaunched(receipt.run_id)
      }
    } catch (err) {
      setError(String(err?.message ?? err))
    } finally {
      setSubmitting(false)
    }
  }

  return jsxs('section', {
    className: 'bench-launcher',
    'aria-label': 'Eval Launcher',
    children: [
      jsxs('div', {
        className: 'bench-toolbar',
        children: [
          jsxs('div', {
            children: [
              jsx('strong', { style: { fontSize: 15, color: 'var(--heading)' }, children: 'Launch Benchmark Run' }),
              jsx('div', {
                className: 'bench-muted',
                children: 'Executes in-process on the connected node supervisor; trials survive window close.',
              }),
            ],
          }),
          jsx(Button, { size: 'xs', variant: 'ghost', onClick: onClose, children: 'Close' }),
        ],
      }),

      error ? jsx('div', { role: 'alert', className: 'bench-banner bench-banner-error', children: error }) : null,

      jsx('div', {
        className: 'bench-chip-row',
        children: [
          ['single_case', 'Single Case'],
          ['selected_cases', 'Selected Cases'],
          ['full_suite', 'Full Suite'],
          ['batch', 'Multi-Suite Batch'],
        ].map(([modeVal, label]) =>
          jsx(
            'button',
            {
              type: 'button',
              className: `bench-pill ${draft.mode === modeVal ? 'bench-pill-active' : ''}`,
              onClick: () => setDraft((prev) => ({ ...prev, mode: modeVal })),
              children: label,
            },
            modeVal,
          ),
        ),
      }),

      jsxs('div', {
        className: 'bench-launcher-grid',
        children: [
          jsxs('div', {
            className: 'bench-launcher-section',
            children: [
              jsx('div', { className: 'bench-section-title', children: `1. Inference Profiles (${draft.selectedProfileIds.length} selected)` }),
              profiles.length === 0
                ? jsx('div', { className: 'bench-muted', children: 'No inference profiles configured on this node.' })
                : jsx('div', {
                    className: 'bench-option-list',
                    children: profiles.map((profile) => {
                      const selected = draft.selectedProfileIds.includes(profile.profile_id)
                      const unusable = !profile.enabled || (profile.uses_node_oauth && (profile.oauth_accounts_ready ?? 0) < 1)
                      return jsxs(
                        'label',
                        {
                          className: `bench-option-row ${selected ? 'bench-option-row-selected' : ''} ${unusable ? 'bench-option-row-disabled' : ''}`,
                          children: [
                            jsxs('div', {
                              style: { display: 'flex', gap: 8, alignItems: 'flex-start' },
                              children: [
                                jsx('input', {
                                  type: 'checkbox',
                                  checked: selected,
                                  disabled: unusable && !selected,
                                  onChange: () => toggleProfile(profile.profile_id),
                                }),
                                jsxs('div', {
                                  children: [
                                    jsx('strong', { children: profile.display_name || profile.model_name }),
                                    jsx('div', { className: 'bench-muted bench-mono', children: `${profile.model_name} (${profile.profile_id})` }),
                                  ],
                                }),
                              ],
                            }),
                            jsx(ProfileBadges, { profile }),
                          ],
                        },
                        profile.profile_id,
                      )
                    }),
                  }),
              preview.usesNodeOauth
                ? jsxs('label', {
                    className: 'bench-banner bench-banner-warn',
                    style: { cursor: 'pointer', justifyContent: 'flex-start' },
                    children: [
                      jsx('input', {
                        type: 'checkbox',
                        checked: oauthConfirmed,
                        onChange: (e) => setOauthConfirmed(e.target.checked),
                      }),
                      jsx('span', {
                        children:
                          'Confirm OAuth subscription usage (allow_node_oauth: true). The Desktop shell will also request native confirmation.',
                      }),
                    ],
                  })
                : null,
            ],
          }),

          jsxs('div', {
            className: 'bench-launcher-section',
            children: [
              jsxs('div', {
                className: 'bench-toolbar',
                children: [
                  jsx('div', { className: 'bench-section-title', children: '2. Target Scope' }),
                  draft.mode === 'batch'
                    ? jsx(Button, {
                        size: 'xs',
                        variant: 'outline',
                        onClick: selectAllVal28,
                        children: 'Select All Validation Suites',
                      })
                    : null,
                ],
              }),
              draft.mode === 'batch'
                ? jsx('div', {
                    className: 'bench-option-list',
                    children: definitions.map((def) => {
                      const selected = draft.selectedSuiteIds.includes(def.definition_id)
                      return jsxs(
                        'label',
                        {
                          className: `bench-option-row ${selected ? 'bench-option-row-selected' : ''} ${def.host_bash ? 'bench-option-row-disabled' : ''}`,
                          children: [
                            jsxs('div', {
                              style: { display: 'flex', gap: 8, alignItems: 'center' },
                              children: [
                                jsx('input', {
                                  type: 'checkbox',
                                  checked: selected,
                                  disabled: def.host_bash && !selected,
                                  onChange: () => toggleSuite(def.definition_id),
                                }),
                                jsxs('div', {
                                  children: [
                                    jsx('strong', { children: def.title || def.definition_id }),
                                    jsx('div', { className: 'bench-muted', children: `${def.case_count} cases` }),
                                  ],
                                }),
                              ],
                            }),
                            jsx(ExecutionClassBadge, { execClass: def.execution_class }),
                          ],
                        },
                        def.definition_id,
                      )
                    }),
                  })
                : jsxs('div', {
                    style: { display: 'flex', flexDirection: 'column', gap: 8 },
                    children: [
                      jsx(Select, {
                        label: 'Eval Suite',
                        value: selectedDef?.definition_id || '',
                        onChange: (defId) => {
                          const nextDef = definitions.find((d) => d.definition_id === defId)
                          setDraft((prev) => ({
                            ...prev,
                            selectedDefinitionId: defId,
                            selectedCaseId: nextDef?.cases?.[0]?.case_id ?? '',
                            selectedCaseIds: [],
                          }))
                        },
                        options: definitions.map((d) => ({
                          value: d.definition_id,
                          label: `${d.title || d.definition_id} (${d.case_count})${d.host_bash ? ' [CLI only]' : ''}`,
                        })),
                      }),
                      draft.mode === 'single_case'
                        ? jsx(Select, {
                            label: 'Case',
                            value: draft.selectedCaseId || casesForDef[0]?.case_id || '',
                            onChange: (cid) => setDraft((prev) => ({ ...prev, selectedCaseId: cid })),
                            options: casesForDef.map((c) => ({
                              value: c.case_id,
                              label: `${c.case_id} (${c.split})`,
                            })),
                          })
                        : null,
                      draft.mode === 'selected_cases'
                        ? jsx('div', {
                            className: 'bench-option-list',
                            children: casesForDef.map((c) => {
                              const checked = draft.selectedCaseIds.includes(c.case_id)
                              return jsxs(
                                'label',
                                {
                                  className: `bench-option-row ${checked ? 'bench-option-row-selected' : ''}`,
                                  children: [
                                    jsxs('div', {
                                      style: { display: 'flex', gap: 8, alignItems: 'center' },
                                      children: [
                                        jsx('input', {
                                          type: 'checkbox',
                                          checked,
                                          onChange: () => toggleCase(c.case_id),
                                        }),
                                        jsx('span', { className: 'bench-mono', children: c.case_id }),
                                      ],
                                    }),
                                    jsx(ExecutionClassBadge, { execClass: c.execution_class }),
                                  ],
                                },
                                c.case_id,
                              )
                            }),
                          })
                        : null,
                    ],
                  }),
            ],
          }),

          jsxs('div', {
            className: 'bench-launcher-section',
            children: [
              jsx('div', { className: 'bench-section-title', children: '3. Execution Options' }),
              jsxs('div', {
                className: 'bench-field-row',
                children: [
                  jsxs('label', {
                    className: 'bench-field',
                    children: [
                      'Scope',
                      jsx(Select, {
                        label: 'Execution Scope',
                        value: draft.scope,
                        onChange: (val) => setDraft((prev) => ({ ...prev, scope: val })),
                        options: [
                          { value: 'auto', label: 'auto (pooled when eligible)' },
                          { value: 'isolated', label: 'isolated (dedicated home)' },
                          { value: 'pooled', label: 'pooled (shared node)' },
                        ],
                      }),
                    ],
                  }),
                  draft.mode === 'full_suite' || draft.mode === 'batch'
                    ? jsxs('label', {
                        className: 'bench-field',
                        children: [
                          'Split',
                          jsx(Select, {
                            label: 'Split',
                            value: draft.split,
                            onChange: (val) => setDraft((prev) => ({ ...prev, split: val })),
                            options: [
                              { value: 'validation', label: 'validation' },
                              { value: 'train', label: 'train' },
                            ],
                          }),
                        ],
                      })
                    : null,
                ],
              }),
              jsxs('div', {
                className: 'bench-field-row',
                children: [
                  jsxs('label', {
                    className: 'bench-field',
                    children: [
                      'Trials / case',
                      jsx(Input, {
                        type: 'number',
                        value: String(draft.trialsPerCase ?? ''),
                        onChange: (e) => setDraft((prev) => ({ ...prev, trialsPerCase: e.target.value })),
                      }),
                    ],
                  }),
                  jsxs('label', {
                    className: 'bench-field',
                    children: [
                      'Concurrency',
                      jsx(Input, {
                        type: 'number',
                        value: String(draft.concurrency ?? ''),
                        onChange: (e) => setDraft((prev) => ({ ...prev, concurrency: e.target.value })),
                      }),
                    ],
                  }),
                  jsxs('label', {
                    className: 'bench-field',
                    children: [
                      'Seed base',
                      jsx(Input, {
                        type: 'number',
                        value: String(draft.seedBase ?? ''),
                        onChange: (e) => setDraft((prev) => ({ ...prev, seedBase: e.target.value })),
                      }),
                    ],
                  }),
                ],
              }),
              jsx('div', {
                className: 'bench-toolbar-group',
                style: { marginTop: 8 },
                children: jsx(Button, {
                  size: 'sm',
                  variant: 'brand',
                  disabled: submitting || !preview.ok || (preview.usesNodeOauth && !oauthConfirmed),
                  onClick: () => void launch(),
                  children: submitting
                    ? 'Launching…'
                    : draft.mode === 'batch'
                      ? `Launch Batch (${draft.selectedSuiteIds.length} suites)`
                      : 'Launch Eval Run',
                }),
              }),
              !preview.ok
                ? jsx('div', { className: 'bench-muted', children: preview.error })
                : null,
            ],
          }),
        ],
      }),
    ],
  })
}

function InlineTrialInspector({ ctx, target, onClose }) {
  const [detail, setDetail] = useState(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [expandedStage, setExpandedStage] = useState('')
  const reqGen = useRef(0)

  const runId = target?.run_id ?? ''
  const trialId = target?.trial_id ?? ''

  const load = useCallback(async () => {
    const mine = ++reqGen.current
    setDetail(null)
    setError('')
    if (!runId || !trialId || !ctx?.eval?.trialDetail) {
      setLoading(false)
      return
    }
    setLoading(true)
    try {
      const res = await ctx.eval.trialDetail(runId, trialId)
      if (mine !== reqGen.current) return
      setDetail(res)
    } catch (err) {
      if (mine !== reqGen.current) return
      setDetail(null)
      setError(String(err?.message ?? err))
    } finally {
      if (mine === reqGen.current) setLoading(false)
    }
  }, [ctx, runId, trialId])

  useEffect(() => {
    setExpandedStage('')
    void load()
  }, [load])

  const reveal = async () => {
    if (!detail?.trial_home || !ctx?.os?.revealPath) return
    try {
      const ok = await ctx.os.revealPath(detail.trial_home)
      if (!ok) toast.info(`Trial home on node: ${detail.trial_home}`)
    } catch {
      toast.info(`Trial home on node: ${detail.trial_home}`)
    }
  }

  const orderedVerdicts = useMemo(() => {
    const list = (detail?.verdicts ?? []).map((v) => ({
      ...v,
      evidenceClass: classifyVerdictOutcome(v.kind, v.provider_reason),
    }))
    const rank = (cls) => (cls === 'fail' ? 0 : cls === 'not_evidence' ? 1 : cls === 'unknown' ? 2 : 3)
    list.sort((a, b) => rank(a.evidenceClass) - rank(b.evidenceClass) || String(a.stage_id ?? '').localeCompare(String(b.stage_id ?? '')))
    return list
  }, [detail])

  return jsxs('section', {
    className: 'bench-inspector-panel',
    'aria-label': 'Inline Trial Inspector',
    children: [
      jsxs('div', {
        className: 'bench-toolbar',
        children: [
          jsxs('div', {
            children: [
              jsxs('div', {
                className: 'bench-chip-row',
                children: [
                  jsx('strong', { className: 'bench-mono', children: `${target.case_id || target.trial_id}` }),
                  detail?.outcome_kind
                    ? jsx(Badge, {
                        variant: slotClassBadge(detail.outcome_kind).variant,
                        children: slotClassBadge(detail.outcome_kind).label,
                      })
                    : null,
                  typeof detail?.score_bp === 'number'
                    ? jsx(Badge, { variant: 'outline', children: formatPassRate(detail.score_bp) })
                    : null,
                ],
              }),
              jsx('div', {
                className: 'bench-muted bench-mono',
                children: `run ${target.run_id} · trial ${target.trial_id}${target.cell_id ? ` · cell ${target.cell_id}` : ''}`,
              }),
            ],
          }),
          jsxs('div', {
            className: 'bench-toolbar-group',
            children: [
              detail?.trial_home && ctx?.os?.revealPath
                ? jsx(Button, { size: 'xs', variant: 'outline', onClick: () => void reveal(), children: 'Reveal Home' })
                : null,
              jsx(Button, { size: 'xs', variant: 'outline', onClick: () => void load(), children: 'Refresh' }),
              jsx(Button, { size: 'xs', variant: 'ghost', onClick: onClose, children: 'Close' }),
            ],
          }),
        ],
      }),

      !supportsNativeTrialTabs(ctx)
        ? jsx('div', {
            className: 'bench-banner',
            children: 'Native Desktop trial tabs are unavailable in this host; showing the inline Trial Inspector.',
          })
        : null,

      loading && !detail ? jsx(LoadingState, { label: 'Loading trial detail…' }) : null,
      error ? jsx(ErrorState, { title: 'Could not load trial detail', message: error, onRetry: () => void load() }) : null,

      detail
        ? jsxs('div', {
            className: 'bench-detail-panel',
            children: [
              jsxs('div', {
                className: 'bench-kv-grid',
                children: [
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Trial / Attempt' }),
                      jsx('div', { className: 'bench-kv-value bench-mono', children: `#${detail.trial_index} · attempt ${detail.attempt}` }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Verdicts' }),
                      jsx('div', {
                        className: 'bench-kv-value',
                        children: `${orderedVerdicts.filter((v) => v.evidenceClass === 'pass').length} pass · ${orderedVerdicts.filter((v) => v.evidenceClass === 'fail').length} fail · ${orderedVerdicts.filter((v) => v.evidenceClass === 'not_evidence').length} not_evidence`,
                      }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Tokens' }),
                      jsx('div', {
                        className: 'bench-kv-value',
                        children: formatTokens(
                          detail.transcript?.usage?.input_tokens ?? detail.evidence?.live?.input_tokens,
                          detail.transcript?.usage?.output_tokens ?? detail.evidence?.live?.output_tokens,
                        ),
                      }),
                    ],
                  }),
                  jsxs('div', {
                    className: 'bench-kv',
                    children: [
                      jsx('div', { className: 'bench-kv-label', children: 'Elapsed / Tools' }),
                      jsx('div', {
                        className: 'bench-kv-value',
                        children: `${formatDurationSecs(detail.evidence?.live?.elapsed_secs)} · ${detail.evidence?.live?.tool_calls ?? '—'} tool calls`,
                      }),
                    ],
                  }),
                ],
              }),

              jsxs('div', {
                children: [
                  jsx('div', { className: 'bench-section-title', style: { marginBottom: 6 }, children: `Verdicts & Unmet Checks (${orderedVerdicts.length})` }),
                  orderedVerdicts.length === 0
                    ? jsx('div', { className: 'bench-muted', children: 'No verdicts recorded yet.' })
                    : jsx('div', {
                        className: 'bench-check-list',
                        children: orderedVerdicts.map((v, vIdx) =>
                          jsxs(
                            'div',
                            {
                              className: `bench-check-item ${v.evidenceClass === 'fail' ? 'bench-check-fail' : v.evidenceClass === 'pass' ? 'bench-check-pass' : ''}`,
                              children: [
                                jsxs('div', {
                                  className: 'bench-toolbar',
                                  children: [
                                    jsxs('div', {
                                      className: 'bench-chip-row',
                                      children: [
                                        jsx(Badge, { variant: slotClassBadge(v.evidenceClass).variant, children: v.kind }),
                                        jsx('strong', { className: 'bench-mono', children: `${v.stage_id} · ${v.check}` }),
                                      ],
                                    }),
                                    jsxs('div', {
                                      className: 'bench-chip-row',
                                      children: [
                                        jsx(Badge, { variant: 'outline', children: v.tier }),
                                        typeof v.score_bp === 'number'
                                          ? jsx(Badge, { variant: 'outline', children: formatPassRate(v.score_bp) })
                                          : null,
                                        v.provider_reason
                                          ? jsx(Badge, { variant: 'yellow', children: v.provider_reason })
                                          : null,
                                      ],
                                    }),
                                  ],
                                }),
                                v.detail ? jsx('div', { className: 'bench-muted', children: v.detail }) : null,
                              ],
                            },
                            v.verdict_id || `${v.stage_id || 'stage'}-${v.check || 'check'}-${vIdx}`,
                          ),
                        ),
                      }),
                ],
              }),

              jsxs('div', {
                children: [
                  jsx('div', { className: 'bench-section-title', style: { marginBottom: 6 }, children: 'Retained Transcript' }),
                  detail.transcript?.stages?.length
                    ? jsx('div', {
                        className: 'bench-detail-panel',
                        children: detail.transcript.stages.map((st, idx) => {
                          const key = `${st.request_id}-${idx}`
                          const isOpen = expandedStage === key
                          return jsxs(
                            'div',
                            {
                              className: 'bench-stage-card',
                              children: [
                                jsxs('div', {
                                  className: 'bench-stage-head',
                                  children: [
                                    jsxs('div', {
                                      className: 'bench-chip-row',
                                      children: [
                                        jsx(Badge, { variant: 'secondary', children: `Request ${idx + 1}` }),
                                        jsx('span', { className: 'bench-mono', children: st.request_id }),
                                        st.lifecycle_state ? jsx(Badge, { variant: 'outline', children: st.lifecycle_state }) : null,
                                      ],
                                    }),
                                    jsxs('div', {
                                      className: 'bench-chip-row',
                                      children: [
                                        jsx('span', {
                                          className: 'bench-muted',
                                          children: `${st.model_turns ?? 0} turns · ${st.tool_calls?.total ?? 0} tool calls · ${formatTokens(st.usage?.input_tokens, st.usage?.output_tokens)}`,
                                        }),
                                        jsx(Button, {
                                          size: 'xs',
                                          variant: 'outline',
                                          onClick: () => setExpandedStage(isOpen ? '' : key),
                                          children: isOpen ? 'Hide Payload' : 'Show Output',
                                        }),
                                      ],
                                    }),
                                  ],
                                }),
                                isOpen
                                  ? jsx('pre', {
                                      className: 'bench-code-block',
                                      children: prettyJson(st.final_output ?? st.outputs ?? st, 12000),
                                    })
                                  : null,
                              ],
                            },
                            key,
                          )
                        }),
                      })
                    : jsx('div', {
                        className: 'bench-banner',
                        children: detail.transcript_unavailable_reason || 'Transcript is not available for this trial.',
                      }),
                ],
              }),
            ],
          })
        : null,
    ],
  })
}

function LiveRunsView({
  ctx,
  nodeDid,
  runs,
  catalogDefinitions,
  selectedRunId,
  onSelectRun,
  runFilter,
  onClearRunFilter,
  onRunsChanged,
}) {
  const [detail, setDetail] = useState(null)
  const [streamStatus, setStreamStatus] = useState('idle')
  const [streamNote, setStreamNote] = useState('')
  const [streamNonce, setStreamNonce] = useState(0)
  const [slotFilter, setSlotFilter] = useState('all')
  const [cancelling, setCancelling] = useState(false)
  const [inlineTarget, setInlineTarget] = useState(null)

  const onRunsChangedRef = useRef(onRunsChanged)
  onRunsChangedRef.current = onRunsChanged

  const defTagsById = useMemo(
    () => new Map((catalogDefinitions ?? []).map((d) => [d.definition_id, d.tags ?? []])),
    [catalogDefinitions],
  )

  const filteredRuns = useMemo(() => {
    if (!runFilter) return runs
    return (runs ?? []).filter((run) => {
      if (runFilter.runIds?.length > 0) return runFilter.runIds.includes(run.run_id)
      if (runFilter.suiteCategory) {
        const cat = normalizeSuiteCategory(run.definition_id, defTagsById.get(run.definition_id))
        if (cat !== runFilter.suiteCategory) return false
      }
      return true
    })
  }, [runs, runFilter, defTagsById])

  const selectedRun =
    filteredRuns.find((r) => r.run_id === selectedRunId) ??
    (runs ?? []).find((r) => r.run_id === selectedRunId) ??
    filteredRuns[0] ??
    null

  const activeRunId = selectedRun?.run_id ?? ''
  const activeRunIsLive = Boolean(selectedRun?.active || selectedRun?.status === 'running')

  useEffect(() => {
    setInlineTarget(null)
  }, [activeRunId, nodeDid])

  useEffect(() => {
    setDetail(null)
    if (!activeRunId || !hasEvalPort(ctx)) {
      setStreamStatus('idle')
      setStreamNote('')
      return
    }
    let alive = true
    let unsubscribe = null
    let refreshedOnTerminal = false

    const closeStream = () => {
      if (typeof unsubscribe === 'function') {
        const fn = unsubscribe
        unsubscribe = null
        try {
          fn()
        } catch {
          // Ignore teardown errors on already-closed streams.
        }
      }
    }

    const notifyDoneOnce = () => {
      if (refreshedOnTerminal) return
      refreshedOnTerminal = true
      onRunsChangedRef.current?.()
    }

    const loadOnce = async (statusOverride) => {
      try {
        const snap = await ctx.eval.runDetail(activeRunId)
        if (!alive) return
        setDetail(snap)
        setStreamStatus(statusOverride || 'snapshot')
      } catch (err) {
        if (!alive) return
        setDetail(null)
        setStreamStatus('error')
        setStreamNote(String(err?.message ?? err))
      }
    }

    if (activeRunIsLive && typeof ctx.eval.streamRun === 'function') {
      setStreamStatus('connecting')
      setStreamNote('')
      void (async () => {
        try {
          const stop = await ctx.eval.streamRun(activeRunId, (rawEvent) => {
            if (!alive) return
            const ev = normalizeStreamEvent(rawEvent)
            if (ev.type === 'snapshot' && ev.detail) {
              setDetail(ev.detail)
              setStreamStatus(ev.detail.active ? 'live' : 'completed')
              setStreamNote('')
              if (!ev.detail.active) {
                closeStream()
                notifyDoneOnce()
              }
            } else if (ev.type === 'complete') {
              setStreamStatus('completed')
              closeStream()
              notifyDoneOnce()
            } else if (ev.type === 'reconnecting') {
              setStreamStatus('reconnecting')
              setStreamNote(ev.message)
            } else if (ev.type === 'expired' || ev.type === 'timeout' || ev.type === 'revoked' || ev.type === 'error') {
              closeStream()
              setStreamStatus(ev.type)
              setStreamNote(ev.message)
              if (ev.type === 'expired' || ev.type === 'timeout') {
                void loadOnce(ev.type)
              }
            }
          })
          if (!alive) {
            if (typeof stop === 'function') stop()
          } else {
            unsubscribe = typeof stop === 'function' ? stop : null
          }
        } catch (err) {
          if (!alive) return
          setStreamNote(String(err?.message ?? err))
          await loadOnce('snapshot')
        }
      })()
    } else {
      void loadOnce('snapshot')
    }

    return () => {
      alive = false
      closeStream()
    }
  }, [ctx, activeRunId, activeRunIsLive, nodeDid, streamNonce])

  const currentDetail = detail?.run_id === activeRunId ? detail : null
  const merged = useMemo(() => mergeRunSlots(currentDetail, selectedRun), [currentDetail, selectedRun])
  const visibleRows = useMemo(() => filterTrialRows(merged.rows, slotFilter), [merged.rows, slotFilter])

  const cancelRun = async () => {
    if (!selectedRun || !ctx?.eval?.cancel) return
    setCancelling(true)
    try {
      const receipt = await ctx.eval.cancel({ node_did: nodeDid, run_id: selectedRun.run_id })
      toast.info(receipt?.cancelled ? `Cancellation requested for ${selectedRun.run_id}` : `Run ${selectedRun.run_id} was already stopped`)
      onRunsChanged()
    } catch (err) {
      toast.error(String(err?.message ?? err))
    } finally {
      setCancelling(false)
    }
  }

  const watchTrial = async (row) => {
    if (!selectedRun || !row?.trial_id) return
    const target = {
      run_id: selectedRun.run_id,
      trial_id: row.trial_id,
      title: `${row.case_id} · ${row.cell_label}`,
      cell_id: row.cell_id,
      case_id: row.case_id,
    }
    const outcome = await openTrialTabWithFallback(ctx, target, (t) => setInlineTarget(t))
    if (outcome.via === 'tab') toast.success(`Opened ${row.case_id} in a Desktop tab`)
  }

  const openActiveTabs = async () => {
    if (!selectedRun) return
    const candidates = merged.rows.filter((r) => r.active && r.trial_id)
    const chosen = candidates.length > 0 ? candidates : merged.rows.filter((r) => r.trial_id).slice(0, 6)
    const targets = chosen.slice(0, 8).map((row) => ({
      run_id: selectedRun.run_id,
      trial_id: row.trial_id,
      title: `${row.case_id} · ${row.cell_label}`,
      cell_id: row.cell_id,
      case_id: row.case_id,
    }))
    const outcome = await openActiveTrialTabsWithFallback(ctx, targets, (first) => setInlineTarget(first))
    if (outcome.via === 'tabs') {
      toast.success(`Opened ${outcome.count} trial tab(s)`)
    } else if (outcome.via === 'inline') {
      toast.info('Native trial tabs unavailable; opened inline Trial Inspector')
    }
  }

  if (!hasEvalPort(ctx)) {
    return jsx(EmptyState, {
      title: 'Eval capability unavailable',
      message: 'Connect a Desktop host that enables the "eval" page capability to watch live runs.',
    })
  }

  return jsxs('div', {
    className: 'bench-split',
    children: [
      jsxs('div', {
        className: 'bench-list-panel',
        children: [
          runFilter
            ? jsxs('div', {
                className: 'bench-banner',
                children: [
                  jsx('span', {
                    children: `Filtered: ${runFilter.modelLabel || runFilter.suiteCategory || 'Scorecard selection'}`,
                  }),
                  jsx(Button, { size: 'xs', variant: 'ghost', onClick: onClearRunFilter, children: 'Clear' }),
                ],
              })
            : null,
          filteredRuns.length === 0
            ? jsx(EmptyState, {
                title: 'No eval runs yet',
                message: 'Launch a single case or suite from Catalog or the Launcher drawer.',
              })
            : filteredRuns.map((run) => {
                const badge = runStatusBadge(run.status)
                const isSelected = selectedRun?.run_id === run.run_id
                return jsxs(
                  'button',
                  {
                    type: 'button',
                    className: `bench-run-item ${isSelected ? 'bench-run-item-active' : ''}`,
                    onClick: () => onSelectRun(run.run_id),
                    children: [
                      jsxs('div', {
                        className: 'bench-case-row',
                        children: [
                          jsxs('span', {
                            className: 'bench-chip-row',
                            children: [
                              run.active ? jsx('span', { className: 'bench-dot-live', 'aria-label': 'Live' }) : null,
                              jsx('strong', { children: run.definition_title || run.definition_id }),
                            ],
                          }),
                          jsx(Badge, { variant: badge.variant, children: badge.label }),
                        ],
                      }),
                      jsx('div', { className: 'bench-muted bench-mono', children: run.run_id }),
                      jsxs('div', {
                        className: 'bench-suite-meta',
                        children: [
                          jsx('span', { children: formatPassRate(run.headline_bp) }),
                          jsx('span', {
                            children: `${run.slots?.passed ?? 0} pass / ${run.slots?.failed ?? 0} fail / ${run.slots?.planned ?? 0} planned`,
                          }),
                        ],
                      }),
                      jsx('div', { className: 'bench-muted', children: formatTimestamp(run.created_at) }),
                    ],
                  },
                  run.run_id,
                )
              }),
        ],
      }),

      selectedRun
        ? jsxs('div', {
            className: 'bench-detail-panel',
            children: [
              jsxs(Card, {
                children: [
                  jsxs(CardHeader, {
                    children: [
                      jsxs('div', {
                        className: 'bench-toolbar',
                        children: [
                          jsxs('div', {
                            children: [
                              jsxs(CardTitle, {
                                children: [
                                  selectedRun.definition_title || selectedRun.definition_id,
                                  ' ',
                                  jsx(Badge, {
                                    variant: runStatusBadge(currentDetail?.status ?? selectedRun.status).variant,
                                    children: runStatusBadge(currentDetail?.status ?? selectedRun.status).label,
                                  }),
                                ],
                              }),
                              jsx(CardDescription, {
                                children: jsxs('span', {
                                  className: 'bench-mono',
                                  children: [
                                    selectedRun.run_id,
                                    ' · split ',
                                    selectedRun.split,
                                    ' · SSE ',
                                    streamStatus,
                                  ],
                                }),
                              }),
                            ],
                          }),
                          jsxs('div', {
                            className: 'bench-toolbar-group',
                            children: [
                              jsx(Button, {
                                size: 'sm',
                                variant: 'secondary',
                                disabled: merged.rows.filter((r) => r.trial_id).length === 0,
                                onClick: () => void openActiveTabs(),
                                children:
                                  merged.counts.active > 0
                                    ? `Open Active Trials in Tabs (${merged.counts.active})`
                                    : 'Open Trials in Tabs',
                              }),
                              (currentDetail?.active ?? selectedRun.active)
                                ? jsx(Button, {
                                    size: 'sm',
                                    variant: 'destructive',
                                    disabled: cancelling,
                                    onClick: () => void cancelRun(),
                                    children: cancelling ? 'Cancelling…' : 'Cancel Run',
                                  })
                                : null,
                            ],
                          }),
                        ],
                      }),
                    ],
                  }),
                  jsxs(CardContent, {
                    children: [
                      streamNote
                        ? jsxs('div', {
                            className: 'bench-banner bench-banner-warn',
                            style: { marginBottom: 12 },
                            children: [
                              jsx('span', { children: streamNote }),
                              activeRunIsLive && streamStatus !== 'live' && streamStatus !== 'connecting'
                                ? jsx(Button, {
                                    size: 'xs',
                                    variant: 'outline',
                                    onClick: () => setStreamNonce((n) => n + 1),
                                    children: 'Reconnect Stream',
                                  })
                                : null,
                            ],
                          })
                        : null,
                      currentDetail?.error
                        ? jsx('div', { className: 'bench-banner bench-banner-error', style: { marginBottom: 12 }, children: currentDetail.error })
                        : null,
                      selectedRun.divergences?.length > 0
                        ? jsxs('div', {
                            className: 'bench-banner bench-banner-warn',
                            style: { marginBottom: 12 },
                            children: [
                              jsx('strong', { children: `${selectedRun.divergences.length} divergence(s): ` }),
                              selectedRun.divergences.map((d) => `${d.code}: ${d.detail}`).join(' · '),
                            ],
                          })
                        : null,
                      jsxs(Grid, {
                        minWidth: 120,
                        children: [
                          jsx(Stat, { label: 'Active', value: merged.counts.active, tone: merged.counts.active > 0 ? 'good' : 'neutral' }),
                          jsx(Stat, { label: 'Passed', value: merged.counts.passed, tone: 'good' }),
                          jsx(Stat, { label: 'Failed', value: merged.counts.failed, tone: merged.counts.failed > 0 ? 'bad' : 'neutral' }),
                          jsx(Stat, { label: 'Not Evidence', value: merged.counts.not_evidence, tone: merged.counts.not_evidence > 0 ? 'warning' : 'neutral' }),
                          jsx(Stat, { label: 'Headline', value: formatPassRate(selectedRun.headline_bp), delta: formatTokens(merged.tokens.input, merged.tokens.output), tone: 'neutral' }),
                        ],
                      }),
                    ],
                  }),
                ],
              }),

              jsx('div', {
                className: 'bench-chip-row',
                children: [
                  ['all', `All (${merged.rows.length})`],
                  ['active', `Active (${merged.counts.active})`],
                  ['failed', `Failed (${merged.counts.failed})`],
                  ['passed', `Passed (${merged.counts.passed})`],
                  ['not_evidence', `Not Evidence (${merged.counts.not_evidence})`],
                ].map(([val, label]) =>
                  jsx(
                    'button',
                    {
                      type: 'button',
                      className: `bench-pill ${slotFilter === val ? 'bench-pill-active' : ''}`,
                      onClick: () => setSlotFilter(val),
                      children: label,
                    },
                    val,
                  ),
                ),
              }),

              visibleRows.length === 0
                ? jsx(EmptyState, {
                    title: 'No trial slots match this filter',
                    message: 'Switch the slot filter above or wait for the supervisor to schedule trials.',
                  })
                : jsx('div', {
                    className: 'bench-heatmap-wrap',
                    children: jsxs('table', {
                      className: 'bench-trial-table',
                      children: [
                        jsx('thead', {
                          children: jsxs('tr', {
                            children: [
                              jsx('th', { children: 'Case' }),
                              jsx('th', { children: 'Model / Cell' }),
                              jsx('th', { children: 'Trial' }),
                              jsx('th', { children: 'Status & Stage' }),
                              jsx('th', { children: 'Score' }),
                              jsx('th', { children: 'Activity' }),
                              jsx('th', { children: 'Actions' }),
                            ],
                          }),
                        }),
                        jsx('tbody', {
                          children: visibleRows.map((row) => {
                            const badge = slotClassBadge(row.status)
                            return jsxs(
                              'tr',
                              {
                                className: row.active
                                  ? 'bench-trial-row-running'
                                  : row.status === 'fail'
                                    ? 'bench-trial-row-fail'
                                    : '',
                                children: [
                                  jsx('td', { className: 'bench-mono', children: row.case_id }),
                                  jsx('td', { children: row.cell_label }),
                                  jsx('td', { className: 'bench-mono', children: `#${row.trial_index} (a${row.attempt})` }),
                                  jsxs('td', {
                                    children: [
                                      jsx(Badge, { variant: badge.variant, children: badge.label }),
                                      row.stage_id
                                        ? jsx('div', { className: 'bench-muted bench-mono', children: row.stage_id })
                                        : row.unmet_count > 0
                                          ? jsx('div', { className: 'bench-muted', children: `${row.unmet_count} unmet check(s)` })
                                          : null,
                                    ],
                                  }),
                                  jsx('td', { className: 'bench-mono', children: formatPassRate(row.score_bp) }),
                                  jsxs('td', {
                                    children: [
                                      jsx('div', { children: formatTokens(row.input_tokens, row.output_tokens) }),
                                      jsx('div', {
                                        className: 'bench-muted',
                                        children: [
                                          row.elapsed_secs != null ? formatDurationSecs(row.elapsed_secs) : null,
                                          row.model_turns != null ? `${row.model_turns}t` : null,
                                          row.tool_calls != null ? `${row.tool_calls} tools` : null,
                                          row.last_tool ? row.last_tool : null,
                                        ]
                                          .filter(Boolean)
                                          .join(' · ') || '—',
                                      }),
                                    ],
                                  }),
                                  jsx('td', {
                                    children: jsxs('div', {
                                      className: 'bench-toolbar-group',
                                      children: [
                                        jsx(Button, {
                                          size: 'xs',
                                          variant: row.active ? 'brand' : 'outline',
                                          disabled: !row.trial_id,
                                          onClick: () => void watchTrial(row),
                                          children: 'Watch in Tab',
                                        }),
                                        jsx(Button, {
                                          size: 'xs',
                                          variant: 'ghost',
                                          disabled: !row.trial_id,
                                          onClick: () =>
                                            setInlineTarget({
                                              run_id: selectedRun.run_id,
                                              trial_id: row.trial_id,
                                              cell_id: row.cell_id,
                                              case_id: row.case_id,
                                            }),
                                          children: 'Inspect',
                                        }),
                                      ],
                                    }),
                                  }),
                                ],
                              },
                              row.key,
                            )
                          }),
                        }),
                      ],
                    }),
                  }),

              inlineTarget
                ? jsx(InlineTrialInspector, {
                    ctx,
                    target: inlineTarget,
                    onClose: () => setInlineTarget(null),
                  })
                : null,
            ],
          })
        : jsx(EmptyState, {
            title: 'Select a run',
            message: 'Pick a run on the left to inspect its trial matrix and live progress.',
          }),
    ],
  })
}

function BenchPage({ ctx }) {
  const [nodeDid, setNodeDid] = useState(() => ctx.shell?.selectedDeployment?.()?.nodeDid ?? '')
  const [nodeLabel, setNodeLabel] = useState(() => ctx.shell?.selectedDeployment?.()?.label ?? '')
  const [tab, setTab] = useState('scorecard')
  const [launcherOpen, setLauncherOpen] = useState(false)

  const [catalog, setCatalog] = useState({ node_did: '', definitions: [], profiles: [] })
  const [runs, setRuns] = useState([])
  const [nodeBaselines, setNodeBaselines] = useState([])
  const [loading, setLoading] = useState(false)
  const [updatedAt, setUpdatedAt] = useState(null)
  const [error, setError] = useState('')

  const [sourceFilter, setSourceFilter] = useState('all')
  const [scorecardSearch, setScorecardSearch] = useState('')
  const [selectedScoreCell, setSelectedScoreCell] = useState(null)

  const [selectedDefId, setSelectedDefId] = useState('')
  const [selectedCaseId, setSelectedCaseId] = useState('')
  const [selectedRunId, setSelectedRunId] = useState('')
  const [runFilter, setRunFilter] = useState(null)

  const emptyLauncherDraft = () => ({
    mode: 'single_case',
    selectedProfileIds: [],
    selectedDefinitionId: '',
    selectedCaseId: '',
    selectedCaseIds: [],
    selectedSuiteIds: [],
    split: 'validation',
    scope: 'auto',
    trialsPerCase: '1',
    concurrency: '1',
    seedBase: '0',
  })

  const [launcherDraft, setLauncherDraft] = useState(emptyLauncherDraft)

  const generation = useRef(0)
  const evalReady = hasEvalPort(ctx)

  const refreshAll = useCallback(async () => {
    const mine = ++generation.current
    const currentNode = ctx.shell?.selectedDeployment?.()?.nodeDid ?? ''
    if (!currentNode) {
      setCatalog({ node_did: '', definitions: [], profiles: [] })
      setRuns([])
      setNodeBaselines([])
      setError('')
      setLoading(false)
      return
    }
    setLoading(true)
    setError('')
    try {
      const [catRes, runsRes, baseRes] = await Promise.allSettled([
        evalReady ? ctx.eval.catalog() : Promise.resolve({ node_did: currentNode, definitions: [], profiles: [] }),
        evalReady ? ctx.eval.listRuns() : Promise.resolve({ node_did: currentNode, runs: [] }),
        loadBaselinesFromNode(ctx, currentNode),
      ])
      if (mine !== generation.current) return
      const errors = []
      if (catRes.status === 'fulfilled' && catRes.value) {
        setCatalog(catRes.value)
        const profilesList = catRes.value.profiles ?? []
        const validProfileIds = new Set(profilesList.map((p) => p.profile_id))
        const firstNonOauthProfile = profilesList.find((p) => p.enabled && !p.uses_node_oauth)?.profile_id
        const firstDef = (catRes.value.definitions ?? [])[0]
        setLauncherDraft((prev) => {
          const kept = prev.selectedProfileIds.filter((id) => validProfileIds.has(id))
          return {
            ...prev,
            selectedProfileIds: kept.length > 0 ? kept : firstNonOauthProfile ? [firstNonOauthProfile] : [],
            selectedDefinitionId: prev.selectedDefinitionId || firstDef?.definition_id || '',
            selectedCaseId: prev.selectedCaseId || firstDef?.cases?.[0]?.case_id || '',
          }
        })
      } else if (catRes.status === 'rejected') {
        setCatalog({ node_did: currentNode, definitions: [], profiles: [] })
        errors.push(`catalog: ${catRes.reason?.message ?? catRes.reason}`)
      }
      if (runsRes.status === 'fulfilled' && runsRes.value) {
        setRuns(runsRes.value.runs ?? [])
      } else if (runsRes.status === 'rejected') {
        setRuns([])
        errors.push(`runs: ${runsRes.reason?.message ?? runsRes.reason}`)
      }
      if (baseRes.status === 'fulfilled') {
        setNodeBaselines(baseRes.value ?? [])
      } else if (baseRes.status === 'rejected') {
        setNodeBaselines([])
        errors.push(`baselines: ${baseRes.reason?.message ?? baseRes.reason}`)
      }
      if (errors.length > 0) setError(errors.join(' · '))
      setUpdatedAt(new Date())
    } finally {
      if (mine === generation.current) setLoading(false)
    }
  }, [ctx, evalReady])

  useEffect(() => {
    void refreshAll()
    const syncNode = () => {
      const dep = ctx.shell?.selectedDeployment?.()
      const nextDid = dep?.nodeDid ?? ''
      const nextLabel = dep?.label ?? ''
      if (nextDid !== nodeDid) {
        generation.current += 1
        setNodeDid(nextDid)
        setNodeLabel(nextLabel)
        setCatalog({ node_did: nextDid, definitions: [], profiles: [] })
        setRuns([])
        setNodeBaselines([])
        setError('')
        setSelectedDefId('')
        setSelectedCaseId('')
        setSelectedRunId('')
        setSelectedScoreCell(null)
        setRunFilter(null)
        setLauncherDraft(emptyLauncherDraft())
      }
    }
    const stopEvent = typeof ctx.onEvent === 'function' ? ctx.onEvent('client-updated', () => { syncNode(); void refreshAll() }) : () => {}
    const stopTimer = typeof ctx.setInterval === 'function' ? ctx.setInterval(syncNode, 1500) : () => {}
    return () => {
      generation.current += 1
      stopEvent()
      stopTimer()
    }
  }, [ctx, nodeDid, refreshAll])

  const scorecard = useMemo(
    () =>
      buildScorecardModel({
        nodeBaselines,
        liveRuns: runs,
        catalogDefinitions: catalog?.definitions ?? [],
        sourceFilter,
        search: scorecardSearch,
      }),
    [nodeBaselines, runs, catalog, sourceFilter, scorecardSearch],
  )

  const handleQuickLaunchSingleCase = async (def, casePreview, profile) => {
    const built = validateAndBuildLaunch({
      mode: 'single_case',
      nodeDid,
      definitions: catalog?.definitions ?? [],
      profiles: catalog?.profiles ?? [],
      selectedProfileIds: [profile.profile_id],
      selectedDefinitionId: def.definition_id,
      selectedCaseId: casePreview.case_id,
      split: casePreview.split === 'train' ? 'train' : 'validation',
      scope: 'auto',
      trialsPerCase: 1,
      concurrency: 1,
      seedBase: 0,
    })
    if (!built.ok) {
      toast.error(built.error)
      return
    }
    try {
      const receipt = await ctx.eval.launch(built.request)
      toast.success(`Started 1 trial of ${casePreview.case_id} (${receipt.run_id})`)
      setSelectedRunId(receipt.run_id)
      setRunFilter(null)
      setTab('runs')
      void refreshAll()
    } catch (err) {
      toast.error(String(err?.message ?? err))
    }
  }

  const openLauncherWithSuite = (suiteSlugOrId, profileId) => {
    const defs = catalog?.definitions ?? []
    const matched =
      defs.find((d) => d.definition_id === suiteSlugOrId) ??
      defs.find((d) => normalizeSuiteCategory(d.definition_id, d.tags) === suiteSlugOrId)
    if (!matched) {
      toast.info(`Suite "${suiteSlugOrId}" is not installed on this node yet.`)
      return
    }
    setLauncherDraft((prev) => ({
      ...prev,
      mode: 'full_suite',
      selectedDefinitionId: matched.definition_id,
      selectedProfileIds: profileId ? [profileId] : prev.selectedProfileIds,
    }))
    setLauncherOpen(true)
  }

  const openLauncherWithCase = (defId, caseId) => {
    setLauncherDraft((prev) => ({
      ...prev,
      mode: 'single_case',
      selectedDefinitionId: defId,
      selectedCaseId: caseId,
    }))
    setLauncherOpen(true)
  }

  const activeCount = runs.filter((r) => r.active || r.status === 'running').length

  return jsx(Page, {
    title: 'Gents Bench',
    description: nodeDid
      ? `Connected node: ${nodeLabel || nodeDid}`
      : 'Connect a runtime node to browse eval suites, launch trials, and compare scorecards.',
    actions: jsxs('div', {
      className: 'bench-toolbar-group',
      children: [
        activeCount > 0 ? jsx(Badge, { variant: 'brand', children: `${activeCount} active` }) : null,
        jsx(LastUpdated, { at: updatedAt, loading }),
        jsx(Button, { size: 'sm', variant: 'outline', disabled: !nodeDid || loading, onClick: () => void refreshAll(), children: 'Refresh' }),
        jsx(Button, {
          size: 'sm',
          variant: 'brand',
          disabled: !nodeDid || !evalReady,
          onClick: () => setLauncherOpen((prev) => !prev),
          children: launcherOpen ? 'Hide Launcher' : 'New Run',
        }),
      ],
    }),
    children: jsxs('div', {
      className: 'gents-bench',
      children: [
        !evalReady
          ? jsx('div', {
              className: 'bench-banner bench-banner-warn',
              children:
                'This host has not attached ctx.eval (requires Page capability "eval"). Reference baselines remain viewable in Scorecard.',
            })
          : null,

        error ? jsx(ErrorState, { title: 'Some bench data failed to load', message: error, onRetry: () => void refreshAll() }) : null,

        launcherOpen
          ? jsx(LauncherDrawer, {
              ctx,
              nodeDid,
              catalog,
              draft: launcherDraft,
              setDraft: setLauncherDraft,
              onClose: () => setLauncherOpen(false),
              onLaunched: (runId) => {
                setLauncherOpen(false)
                if (runId) setSelectedRunId(runId)
                setRunFilter(null)
                setTab('runs')
                void refreshAll()
              },
            })
          : null,

        jsx(Separator, {}),

        jsx(Tabs, {
          value: tab,
          onChange: setTab,
          items: [
            {
              value: 'scorecard',
              label: 'Scorecard',
              content: jsx(ScorecardView, {
                ctx,
                nodeDid,
                scorecard,
                sourceFilter,
                setSourceFilter,
                search: scorecardSearch,
                setSearch: setScorecardSearch,
                selectedCell: selectedScoreCell,
                onSelectCell: setSelectedScoreCell,
                onFilterToRuns: (filter) => {
                  setRunFilter(filter)
                  if (filter.runIds?.length) setSelectedRunId(filter.runIds[0])
                  setTab('runs')
                },
                onOpenLauncherForSuite: openLauncherWithSuite,
                onBaselinesChanged: () => void refreshAll(),
              }),
            },
            {
              value: 'catalog',
              label: `Catalog & Cases (${catalog?.definitions?.length ?? 0})`,
              content: jsx(CatalogView, {
                ctx,
                nodeDid,
                catalog,
                selectedDefId,
                selectedCaseId,
                onSelectCase: (defId, caseId) => {
                  setSelectedDefId(defId)
                  setSelectedCaseId(caseId)
                },
                onQuickLaunchSingleCase: handleQuickLaunchSingleCase,
                onAddToLauncher: openLauncherWithCase,
                onLaunchSuite: (defId) => openLauncherWithSuite(defId, ''),
              }),
            },
            {
              value: 'runs',
              label: activeCount > 0 ? `Live Runs (${runs.length} · ${activeCount} live)` : `Live Runs (${runs.length})`,
              content: jsx(LiveRunsView, {
                ctx,
                nodeDid,
                runs,
                catalogDefinitions: catalog?.definitions ?? [],
                selectedRunId,
                onSelectRun: setSelectedRunId,
                runFilter,
                onClearRunFilter: () => setRunFilter(null),
                onRunsChanged: refreshAll,
              }),
            },
          ],
        }),
      ],
    }),
  })
}

export default {
  id: 'bench',
  name: 'Bench',
  description: 'Compare model scorecards, inspect eval cases and criteria, launch trials, and watch live runs.',
  register(ctx) {
    ctx.registerMany([
      {
        id: 'nav',
        area: NAV_AREA,
        order: 55,
        data: {
          id: 'bench:nav',
          label: 'Bench',
          icon: 'list',
          to: { name: 'plugin', pluginId: 'bench' },
          placement: 'footer',
          order: 55,
        },
      },
      {
        id: 'page',
        area: PLUGIN_PAGE_AREA,
        render: () => jsx(BenchPage, { ctx }),
      },
    ])
  },
}
