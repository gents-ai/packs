import {
  Badge,
  Button,
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  EmptyState,
  ErrorState,
  Fact,
  Grid,
  Input,
  LastUpdated,
  LoadingState,
  NAV_AREA,
  PLUGIN_PAGE_AREA,
  Page,
  Select,
  Stat,
  Tabs,
  toast,
  useQuery,
  useWrite,
} from '@gents/ux-sdk'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { jsx, jsxs } from 'react/jsx-runtime'

// ---- logic: pure functions, tested by tests/*_test.mjs ----

export const BASELINES_SURFACE = 'bench-baselines'
export const LIST_BASELINES_TOOL = 'list_bench_baselines'
export const UPSERT_BASELINE_TOOL = 'upsert_bench_baseline'

export const MAX_CLUSTER_NODES = 4
export const MAX_PLANNED_SLOTS_PER_RUN = 1024
export const MAX_PLANNED_SLOTS_PER_BATCH = 4096

export const BENCH_SUITES = [
  { id: 'composite-apps', label: 'Composite Apps', shortLabel: 'Composite' },
  { id: 'access-matrix', label: 'Access Matrix', shortLabel: 'Access' },
  { id: 'org-lifecycle', label: 'Org Lifecycle', shortLabel: 'Org Life' },
  { id: 'breaking-migration', label: 'Breaking Migration', shortLabel: 'Migration' },
  { id: 'live-views', label: 'Live Views', shortLabel: 'Live Views' },
  { id: 'operations-triage', label: 'Operations Triage', shortLabel: 'Ops Triage' },
  { id: 'inherited-node-repair', label: 'Inherited Node Repair', shortLabel: 'Node Repair' },
  { id: 'pack-release-lifecycle', label: 'Pack Release Lifecycle', shortLabel: 'Pack Release' },
]

const BENCH_SUITE_IDS = new Set(BENCH_SUITES.map((s) => s.id))

export function parseStrictInt(raw) {
  const text = String(raw ?? '').trim()
  if (!/^-?\d+$/.test(text)) return null
  const num = Number(text)
  return Number.isSafeInteger(num) ? num : null
}

export function toggleInList(list, item) {
  return list.includes(item) ? list.filter((x) => x !== item) : [...list, item]
}

export function resolveDataNodeDid(ctx) {
  if (ctx?.eval && 'nodeDid' in ctx.eval) return ctx.eval.nodeDid || ''
  if (ctx?.data && 'nodeDid' in ctx.data) return ctx.data.nodeDid || ''
  return ctx?.shell?.selectedDeployment?.()?.nodeDid || ''
}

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
  return typeof bp === 'number' && Number.isFinite(bp) ? `${(bp / 100).toFixed(1)}%` : '—'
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
  return `${formatCompactNumber((hasIn ? inputTokens : 0) + (hasOut ? outputTokens : 0))} tok`
}

export function formatCostUsd(micros) {
  if (typeof micros !== 'number' || !Number.isFinite(micros)) return '—'
  if (micros === 0) return 'local'
  const usd = micros / 1_000_000
  return usd < 0.01 ? `$${usd.toFixed(4)}` : `$${usd.toFixed(2)}`
}

export function formatDurationSecs(secs) {
  if (typeof secs !== 'number' || !Number.isFinite(secs) || secs < 0) return '—'
  const whole = Math.floor(secs)
  const mins = Math.floor(whole / 60)
  if (mins >= 60) return `${Math.floor(mins / 60)}h ${mins % 60}m`
  return mins > 0 ? `${mins}m ${whole % 60}s` : `${whole}s`
}

export function formatTimestamp(iso) {
  if (!iso || typeof iso !== 'string') return '—'
  const d = new Date(iso)
  return Number.isNaN(d.getTime()) ? iso : `${d.toISOString().replace('T', ' ').slice(0, 16)}Z`
}

export function formatExecutionClass(execClass) {
  if (!execClass || typeof execClass !== 'object') return { key: 'unknown', label: 'Unknown', variant: 'outline' }
  if (execClass.kind === 'pooled') return { key: 'pooled', label: 'Pooled', variant: 'success' }
  if (execClass.kind === 'isolated') return { key: 'isolated', label: 'Isolated', variant: 'secondary' }
  if (execClass.kind === 'multi_node') {
    const nodes = Number.isInteger(execClass.nodes) ? execClass.nodes : 2
    return { key: 'multi_node', label: `Multi-Node (${nodes})`, variant: 'purple' }
  }
  return { key: String(execClass.kind ?? 'unknown'), label: String(execClass.kind ?? 'Unknown'), variant: 'outline' }
}

export function runStatusBadge(status) {
  const map = {
    running: { label: 'Running', variant: 'brand' },
    completed: { label: 'Completed', variant: 'success' },
    cancelled: { label: 'Cancelled', variant: 'yellow' },
    failed: { label: 'Failed', variant: 'destructive' },
    invalidated: { label: 'Invalidated', variant: 'outline' },
  }
  return map[status] ?? { label: String(status ?? 'unknown'), variant: 'outline' }
}

// Exact mirror of `gents::eval::outcome::classify` (`crates/gents/src/eval/outcome.rs`).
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
    default:
      return 'unknown'
  }
}

export function slotClassBadge(slotClass) {
  const map = {
    running: { label: 'Active', variant: 'brand' },
    pass: { label: 'Pass', variant: 'success' },
    fail: { label: 'Fail', variant: 'destructive' },
    not_evidence: { label: 'Not Evidence', variant: 'yellow' },
    abandoned: { label: 'Abandoned', variant: 'outline' },
    unknown: { label: 'Unknown', variant: 'secondary' },
    planned: { label: 'Planned', variant: 'outline' },
  }
  return map[slotClass] ?? { label: String(slotClass ?? 'unknown'), variant: 'outline' }
}

export function heatmapTone(bp) {
  if (typeof bp !== 'number' || !Number.isFinite(bp)) return 'empty'
  if (bp >= 6500) return 'high'
  if (bp >= 4000) return 'mid'
  return bp > 0 ? 'low' : 'zero'
}

export function prettyJson(value, maxChars = 16000) {
  if (value === undefined || value === null) return ''
  let text
  try { text = typeof value === 'string' ? value : JSON.stringify(value, null, 2) } catch { text = String(value) }
  return text.length > maxChars ? `${text.slice(0, maxChars)}\n… (truncated)` : text
}

export function liveReportHeadlineBp(detail) {
  const cells = detail?.view?.report?.cells
  if (!Array.isArray(cells) || cells.length !== 1) return null
  return typeof cells[0]?.headline_bp === 'number' ? cells[0].headline_bp : null
}

// Primary metric for a cell: actual pass rate when trial counts are known, else mean headline score.
export function cellDisplayBp(cell) {
  if (!cell) return null
  return cell.trialsKnown && typeof cell.passRateBp === 'number' ? cell.passRateBp : cell.headlineBp ?? cell.passRateBp ?? null
}

export function buildScorecardModel({
  nodeBaselines = [],
  liveRuns = [],
  catalogDefinitions = [],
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
      })
    }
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
        source: meta.source, // 'live' | 'baseline'
        profileId: meta.profileId || '',
        split: meta.split,
        cells: new Map(),
      })
    }
    return models.get(key)
  }

  if (sourceFilter !== 'live') {
    const dedup = new Map()
    for (const row of nodeBaselines ?? []) {
      if (!row?.model_id) continue
      const rowSplit = row.split || 'validation'
      if (splitFilter !== 'all' && rowSplit !== splitFilter) continue
      const cat = normalizeSuiteCategory(row.suite_category || row.suite_id)
      if (!suiteLabels.has(cat)) suiteLabels.set(cat, { id: cat, label: cat, shortLabel: cat })
      const ckpt = String(row.checkpoint ?? '').trim()
      const key = JSON.stringify([row.model_id, ckpt, cat, rowSplit])
      const previous = dedup.get(key)
      if (previous && (previous.recorded_at || '') > (row.recorded_at || '')) continue
      dedup.set(key, { ...row, split: rowSplit, checkpoint: ckpt, suite_category: cat })
    }
    for (const row of dedup.values()) {
      const model = ensureModel(`base:${JSON.stringify([row.model_id, row.checkpoint, row.split])}`, {
        split: row.split,
        modelId: row.model_id,
        label: row.model_label || (row.checkpoint ? `${row.model_id} (${row.checkpoint})` : row.model_id),
        family: row.model_family || '',
        checkpoint: row.checkpoint,
        source: 'baseline',
      })
      const passed = Number.isInteger(row.passed_trials) ? row.passed_trials : null
      const total = passed != null && Number.isInteger(row.total_trials) ? row.total_trials : 0
      const passRateBp = total > 0 ? Math.round((passed / total) * 10000) : typeof row.pass_rate_bp === 'number' ? row.pass_rate_bp : null
      model.cells.set(row.suite_category, {
        suiteCategory: row.suite_category,
        passRateBp,
        headlineBp: null, // BenchBaseline records pass rate, not a mean score.
        passedTrials: passed,
        totalTrials: total,
        trialsKnown: total > 0,
        inputTokens: typeof row.input_tokens === 'number' ? row.input_tokens : null,
        outputTokens: typeof row.output_tokens === 'number' ? row.output_tokens : null,
        costUsdMicros: typeof row.cost_usd_micros === 'number' ? row.cost_usd_micros : null,
        runIds: [],
        source: 'baseline',
        recordedAt: row.recorded_at || '',
        notes: row.notes || '',
      })
    }
  }

  // Comparability versions belong to one split. Do not mix training and
  // validation data, even when the operator selects All splits.
  if (sourceFilter !== 'baselines') {
    const group = (run, cell, modelName) => `live:${JSON.stringify([cell.inference_profile_id || modelName, run.split || 'validation'])}`
    const latestVersionByBucket = new Map()
    for (const run of liveRuns ?? []) {
      if (!run || run.status !== 'completed') continue
      if (splitFilter !== 'all' && (run.split || 'validation') !== splitFilter) continue
      const cat = normalizeSuiteCategory(run.definition_id, defTagsById.get(run.definition_id))
      const ver = Number.isInteger(run.comparability_version) ? run.comparability_version : 0
      for (const cell of Array.isArray(run.cells) ? run.cells : []) {
        const modelName = cell.model_name || cell.label || cell.inference_profile_id || cell.cell_id
        const bucket = `${group(run, cell, modelName)}::${cat}`
        const prev = latestVersionByBucket.get(bucket)
        if (prev === undefined || ver > prev) latestVersionByBucket.set(bucket, ver)
      }
    }

    for (const run of liveRuns ?? []) {
      if (!run || run.status !== 'completed') continue
      if (splitFilter !== 'all' && (run.split || 'validation') !== splitFilter) continue
      const cat = normalizeSuiteCategory(run.definition_id, defTagsById.get(run.definition_id))
      const ver = Number.isInteger(run.comparability_version) ? run.comparability_version : 0
      if (!suiteLabels.has(cat)) {
        suiteLabels.set(cat, {
          id: cat,
          label: run.definition_title || run.definition_id,
          shortLabel: cat.length > 16 ? `${cat.slice(0, 15)}…` : cat,
        })
      }
      const runCells = Array.isArray(run.cells) ? run.cells : []
      for (const cell of runCells) {
        const singleCell = runCells.length === 1
        const scoredSlots = singleCell ? (run.slots?.scored ?? 0) : 0
        if (typeof cell.headline_bp !== 'number' && scoredSlots === 0) continue
        const modelName = cell.model_name || cell.label || cell.inference_profile_id || cell.cell_id
        const modelKey = group(run, cell, modelName)
        if (ver < (latestVersionByBucket.get(`${modelKey}::${cat}`) ?? 0)) continue

        const model = ensureModel(modelKey, {
          modelId: modelName,
          split: run.split || 'validation',
          label: cell.label && cell.label !== modelName ? `${modelName} (${cell.label})` : modelName,
          family: 'Connected Node',
          checkpoint: '',
          source: 'live',
          profileId: cell.inference_profile_id || '',
        })
        const existing = model.cells.get(cat) ?? {
          suiteCategory: cat,
          headlineWeightedSum: 0,
          headlineWeight: 0,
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
        } else {
          existing.trialsKnown = false
        }
        if (typeof cell.headline_bp === 'number') {
          const weight = singleCell && scoredSlots > 0 ? scoredSlots : 1
          existing.headlineWeightedSum += cell.headline_bp * weight
          existing.headlineWeight += weight
        }
        if (typeof cell.input_tokens === 'number') { existing.inputTokens += cell.input_tokens; existing.hasTokens = true }
        if (typeof cell.output_tokens === 'number') { existing.outputTokens += cell.output_tokens; existing.hasTokens = true }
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
    if (needle && ![model.label, model.modelId, model.family, model.checkpoint].some((v) => v.toLowerCase().includes(needle))) {
      continue
    }
    const resolvedCells = {}
    let totalPassed = 0
    let totalTrials = 0
    let allTrialsKnown = model.cells.size > 0
    let headlineWeightedSum = 0
    let headlineWeight = 0
    let totalIn = 0
    let totalOut = 0
    let hasTokens = false
    let totalCost = 0
    let hasCost = false
    const allRunIds = []

    for (const [cat, raw] of model.cells.entries()) {
      const trialsKnown = Boolean(raw.trialsKnown && raw.totalTrials > 0)
      let passRateBp = raw.passRateBp ?? null
      let headlineBp = raw.headlineBp ?? null
      if (raw.source === 'live') {
        passRateBp = trialsKnown ? Math.round((raw.passedTrials / raw.totalTrials) * 10000) : null
        headlineBp = raw.headlineWeight > 0 ? Math.round(raw.headlineWeightedSum / raw.headlineWeight) : null
      }
      const inTok = raw.source === 'live' ? (raw.hasTokens ? raw.inputTokens : null) : raw.inputTokens
      const outTok = raw.source === 'live' ? (raw.hasTokens ? raw.outputTokens : null) : raw.outputTokens
      const cell = {
        suiteCategory: cat,
        passRateBp,
        headlineBp,
        passedTrials: raw.passedTrials,
        totalTrials: raw.totalTrials,
        trialsKnown,
        inputTokens: inTok,
        outputTokens: outTok,
        costUsdMicros: raw.costUsdMicros ?? null,
        runIds: raw.runIds ?? [],
        source: raw.source,
        recordedAt: raw.recordedAt || '',
        notes: raw.notes || '',
      }
      resolvedCells[cat] = cell
      if (!trialsKnown) allTrialsKnown = false
      totalPassed += cell.passedTrials
      totalTrials += cell.totalTrials
      if (typeof cell.headlineBp === 'number') {
        const w = trialsKnown ? cell.totalTrials : Math.max(1, cell.runIds.length)
        headlineWeightedSum += cell.headlineBp * w
        headlineWeight += w
      }
      if (typeof inTok === 'number') { totalIn += inTok; hasTokens = true }
      if (typeof outTok === 'number') { totalOut += outTok; hasTokens = true }
      if (typeof cell.costUsdMicros === 'number') { totalCost += cell.costUsdMicros; hasCost = true }
      for (const runId of cell.runIds) if (!allRunIds.includes(runId)) allRunIds.push(runId)
    }

    const trialsKnown = allTrialsKnown && totalTrials > 0
    const overallPassRateBp = trialsKnown ? Math.round((totalPassed / totalTrials) * 10000) : model.cells.size === 1 ? model.cells.values().next().value.passRateBp ?? null : null
    const overallHeadlineBp = headlineWeight > 0 ? Math.round(headlineWeightedSum / headlineWeight) : null

    rows.push({
      key: model.key,
      modelId: model.modelId,
      label: model.label,
      family: model.family,
      checkpoint: model.checkpoint,
      source: model.source,
      profileId: model.profileId,
      split: model.split,
      overallPassRateBp,
      overallHeadlineBp,
      overallBp: overallPassRateBp ?? overallHeadlineBp,
      trialsKnown,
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
    const bpDiff = (b.overallBp ?? -1) - (a.overallBp ?? -1)
    if (bpDiff !== 0) return bpDiff
    if (a.source !== b.source) return a.source === 'live' ? -1 : 1
    return a.label.localeCompare(b.label)
  })

  const topRow = rows.find((r) => typeof r.overallBp === 'number') ?? null
  return {
    suites: orderedSuites,
    rows,
    chartData: rows.filter((r) => typeof r.overallBp === 'number').slice(0, 10).map((r) => ({
      model: r.label.length > 22 ? `${r.label.slice(0, 21)}…` : r.label,
      score: Number((r.overallBp / 100).toFixed(1)),
    })),
    stats: {
      topLabel: topRow ? topRow.label : 'No completed runs yet',
      topBp: topRow?.overallBp ?? null,
      liveRunsTotal: (liveRuns ?? []).length,
      completedRunsCount: (liveRuns ?? []).filter((r) => r.status === 'completed').length,
      activeRunsCount: (liveRuns ?? []).filter((r) => r.active || r.status === 'running').length,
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
      shortSuiteTitle(def.title, def.definition_id).toLowerCase().includes(needle) ||
      normalizeSuiteCategory(def.definition_id, def.tags).replace(/-/g, ' ').includes(needle) ||
      (def.tags ?? []).some((t) => String(t).toLowerCase().includes(needle))

    const cases = (def.cases ?? []).filter((c) => {
      if (c.split === 'held_out') return false
      if (split !== 'all' && c.split !== split) return false
      if (executionClass !== 'all' && c.execution_class?.kind !== executionClass) return false
      if (!needle || defMatches) return true
      if (String(c.case_id ?? '').toLowerCase().includes(needle) || String(c.case_id ?? '').replace(/[_-]+/g, ' ').toLowerCase().includes(needle)) return true
      return (c.stage_previews ?? []).some(
        (s) => String(s.stage_id ?? '').toLowerCase().includes(needle) || String(s.preview ?? '').toLowerCase().includes(needle),
      )
    })
    if (cases.length === 0 && (split !== 'all' || executionClass !== 'all' || !defMatches)) continue
    out.push({ ...def, filteredCases: cases })
  }
  return out
}

export function slugifyCellId(raw, index) {
  const base = String(raw ?? '').toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '')
  return base || `cell-${index + 1}`
}

function validateSuitePlacementAndScope(def, selectedCases, scope) {
  if (def.host_bash) {
    return `Suite ${def.definition_id} requires host_bash, which is refused over HTTP; run it from the CLI.`
  }
  if (def.execution_class?.kind === 'multi_node') {
    const nodes = def.execution_class.nodes ?? 2
    if (nodes > MAX_CLUSTER_NODES) {
      return `Multi-node suite ${def.definition_id} (${nodes} nodes) exceeds the embedded ceiling (${MAX_CLUSTER_NODES}).`
    }
    if (scope === 'pooled') {
      return `Multi-node suite ${def.definition_id} cannot run with scope "pooled"; choose "auto" or "isolated".`
    }
  }
  if (scope === 'pooled') {
    const isolatedCase = (selectedCases ?? []).find((c) => c.execution_class?.kind === 'isolated')
    if (isolatedCase) {
      return `Case ${isolatedCase.case_id} in ${def.definition_id} requires isolated execution and cannot run with scope "pooled"; choose "auto" or "isolated".`
    }
  }
  return null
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
  if (!['single_case', 'selected_cases', 'full_suite', 'batch'].includes(mode)) return { ok: false, error: 'Select a launch mode.' }
  if (!['auto', 'pooled', 'isolated'].includes(scope)) return { ok: false, error: `Unsupported scope ${scope}.` }
  if (!['validation', 'train'].includes(split)) return { ok: false, error: `Split ${split} is not launchable; choose validation or train.` }

  const trials = parseStrictInt(trialsPerCase)
  if (trials === null || trials < 1) return { ok: false, error: 'Trials per case must be a positive whole number.' }
  const conc = parseStrictInt(concurrency)
  if (conc === null || conc < 1) return { ok: false, error: 'Concurrency must be a positive whole number.' }
  const seed = parseStrictInt(seedBase)
  if (seed === null) return { ok: false, error: 'Seed base must be a whole number.' }

  const profileMap = new Map((profiles ?? []).map((p) => [p.profile_id, p]))
  const chosenProfiles = []
  const seenProfiles = new Set()
  for (const id of selectedProfileIds ?? []) {
    if (seenProfiles.has(id)) continue
    const profile = profileMap.get(id)
    if (!profile) return { ok: false, error: `Inference profile ${id} was not found on this node.` }
    if (!profile.enabled) return { ok: false, error: `Inference profile ${profile.display_name || id} is disabled.` }
    if (profile.uses_node_oauth && (profile.oauth_accounts_ready ?? 0) < 1) {
      return { ok: false, error: `OAuth profile ${profile.display_name || id} has no ready subscription accounts on this node.` }
    }
    seenProfiles.add(id)
    chosenProfiles.push(profile)
  }
  if (chosenProfiles.length === 0) return { ok: false, error: 'Select at least one enabled inference profile.' }

  const usesNodeOauth = chosenProfiles.some((p) => Boolean(p.uses_node_oauth))
  const usedCellIds = new Set()
  const cells = chosenProfiles.map((profile, idx) => {
    let cellId = slugifyCellId(profile.profile_id, idx)
    while (usedCellIds.has(cellId)) cellId = `${cellId}-${idx + 1}`
    usedCellIds.add(cellId)
    return { cell_id: cellId, label: profile.display_name || profile.model_name || profile.profile_id, inference_profile_id: profile.profile_id }
  })

  const defMap = new Map((definitions ?? []).map((d) => [d.definition_id, d]))
  const topologyKey = (def) => (def?.execution_class?.kind === 'multi_node' ? `multi_node:${def.execution_class.nodes ?? 2}` : 'single_node')

  if (mode === 'batch') {
    const suiteIds = Array.from(new Set(selectedSuiteIds ?? [])).filter(Boolean)
    if (suiteIds.length === 0) return { ok: false, error: 'Select at least one suite for a multi-suite batch launch.' }
    const runs = []
    let expectedTopology = null
    let batchSlots = 0
    for (const defId of suiteIds) {
      const def = defMap.get(defId)
      if (!def) return { ok: false, error: `Suite ${defId} was not found in the node catalog.` }
      const matchingCases = (def.cases ?? []).filter((c) => c.split === split)
      if (matchingCases.length === 0) return { ok: false, error: `Suite ${defId} has no ${split} cases to run.` }
      const placementErr = validateSuitePlacementAndScope(def, matchingCases, scope)
      if (placementErr) return { ok: false, error: placementErr }
      const topo = topologyKey(def)
      if (expectedTopology === null) expectedTopology = topo
      else if (topo !== expectedTopology) {
        return { ok: false, error: 'Batch launches require all selected suites to share the same node topology.' }
      }
      const runSlots = matchingCases.length * cells.length * trials
      if (runSlots > MAX_PLANNED_SLOTS_PER_RUN) {
        return { ok: false, error: `Suite ${defId} plans ${runSlots} slots, exceeding the per-run limit (${MAX_PLANNED_SLOTS_PER_RUN}).` }
      }
      batchSlots += runSlots
      if (batchSlots > MAX_PLANNED_SLOTS_PER_BATCH) {
        return { ok: false, error: `Batch plans ${batchSlots} slots, exceeding the batch limit (${MAX_PLANNED_SLOTS_PER_BATCH}).` }
      }
      runs.push({
        definition_id: defId,
        split,
        cells,
        scope,
        trials_per_case: trials,
        concurrency: conc,
        seed_base: seed,
      })
    }
    return {
      ok: true,
      kind: 'batch',
      usesNodeOauth,
      plannedSlots: batchSlots,
      request: { batch_id: batchId || `bench-batch-${Date.now().toString(36)}`, runs },
    }
  }

  const def = defMap.get(selectedDefinitionId)
  if (!def) return { ok: false, error: 'Select an eval suite before launching.' }

  let caseIds
  let selectedCases = []
  let effectiveSplit = split
  if (mode === 'single_case') {
    if (!selectedCaseId) return { ok: false, error: 'Select a case to run.' }
    const found = (def.cases ?? []).find((c) => c.case_id === selectedCaseId)
    if (!found) return { ok: false, error: `Case ${selectedCaseId} was not found in ${def.definition_id}.` }
    if (found.split === 'held_out') return { ok: false, error: 'held_out cases cannot be launched from Desktop.' }
    effectiveSplit = found.split === 'train' ? 'train' : 'validation'
    caseIds = [found.case_id]
    selectedCases = [found]
  } else if (mode === 'selected_cases') {
    const picked = Array.from(new Set(selectedCaseIds ?? [])).filter(Boolean)
    if (picked.length === 0) return { ok: false, error: 'Select at least one case to run.' }
    const splitsFound = new Set()
    for (const cid of picked) {
      const found = (def.cases ?? []).find((c) => c.case_id === cid)
      if (!found) return { ok: false, error: `Case ${cid} was not found in ${def.definition_id}.` }
      if (found.split === 'held_out') return { ok: false, error: `Case ${cid} belongs to held_out and cannot be launched.` }
      splitsFound.add(found.split)
      selectedCases.push(found)
    }
    if (splitsFound.size > 1) return { ok: false, error: 'Selected cases span multiple splits; select cases from a single split.' }
    effectiveSplit = splitsFound.has('train') ? 'train' : 'validation'
    caseIds = picked
  } else {
    selectedCases = (def.cases ?? []).filter((c) => c.split === split)
    if (selectedCases.length === 0) return { ok: false, error: `Suite ${def.definition_id} has no ${split} cases.` }
  }

  const placementErr = validateSuitePlacementAndScope(def, selectedCases, scope)
  if (placementErr) return { ok: false, error: placementErr }

  const plannedSlots = selectedCases.length * cells.length * trials
  if (plannedSlots < 1 || plannedSlots > MAX_PLANNED_SLOTS_PER_RUN) {
    return { ok: false, error: `Planned trial slots (${plannedSlots}) must be between 1 and ${MAX_PLANNED_SLOTS_PER_RUN}.` }
  }

  return {
    ok: true,
    kind: 'single',
    usesNodeOauth,
    plannedSlots,
    request: {
      definition_id: def.definition_id,
      split: effectiveSplit,
      ...(caseIds ? { case_ids: caseIds } : {}),
      cells,
      scope,
      trials_per_case: trials,
      concurrency: conc,
      seed_base: seed,
    },
  }
}

// Desktop bridge failures can be Error instances, nested data, or strings
// already coerced by the SDK. Only display known diagnostic fields.
export function errorText(error, fallback = 'Request failed. Please retry.') {
  const read = (value, depth) => {
    if (value == null || depth > 5) return ''
    if (typeof value === 'string') {
      const text = value.replace(/\[object Object\]/gi, '').trim().replace(/[:;\s-]+$/, '')
      if (text.startsWith('{') && text.endsWith('}')) {
        try { return read(JSON.parse(text), depth + 1) } catch { /* plain text */ }
      }
      return text
    }
    if (typeof value === 'number') return String(value)
    if (Array.isArray(value)) return value.slice(0, 3).map((item) => read(item, depth + 1)).filter(Boolean).join(' · ')
    if (typeof value !== 'object') return ''
    const code = typeof value.code === 'number' || typeof value.code === 'string' ? read(value.code, depth + 1) : ''
    for (const field of ['message', 'error', 'detail', 'reason', 'description', 'cause', 'errors', 'details']) {
      const text = read(value[field], depth + 1)
      if (text) return code && !text.includes(code) ? `${text} (${code})` : text
    }
    return code ? `Request failed (${code})` : ''
  }
  return (read(error, 0) || fallback).slice(0, 500)
}

// The data change subscription is independent of ctx.eval.streamRun. Read
// snapshots on a timer instead of relying on a subscription for these surfaces.
function useBenchQuery(ctx, surface, tool, { enabled, args, intervalMs }) {
  const q = useQuery(ctx, surface, tool, { enabled, args, live: false, pages: 'all' })
  const latest = useRef(q)
  latest.current = q
  useEffect(() => {
    if (!enabled || !intervalMs) return
    const timer = setInterval(() => {
      if (!latest.current.loading) latest.current.refresh()
    }, intervalMs)
    return () => clearInterval(timer)
  }, [enabled, intervalMs, surface, tool])
  return q
}

export function normalizeStreamEvent(raw) {
  if (!raw || typeof raw !== 'object') return { type: 'unknown', detail: null, message: '' }
  if (raw.kind === 'snapshot') return { type: 'snapshot', detail: raw.detail ?? null, message: '' }
  if (raw.kind === 'complete') return { type: 'complete', detail: null, message: '' }
  if (raw.kind === 'reconnecting') {
    const ms = raw.delay_ms
    return { type: 'reconnecting', detail: null, message: typeof ms === 'number' ? `Reconnecting in ${Math.max(1, Math.round(ms / 1000))}s…` : 'Reconnecting…' }
  }
  if (raw.kind === 'error') {
    return { type: 'error', detail: null, message: errorText(raw, 'Stream error') }
  }
  return { type: 'unknown', detail: null, message: '' }
}

// Manages `evalApi.streamRun` safely even when terminal events or unmount occur before `streamRun` resolves.
export function subscribeRunStream(evalApi, runId, { onSnapshot, onStatus, onTerminal, onFallbackLoad }) {
  let disposed = false
  let streamClosed = false
  let unsubscribe = null
  let notifiedTerminal = false

  const closeStream = () => {
    streamClosed = true
    if (typeof unsubscribe === 'function') {
      const fn = unsubscribe
      unsubscribe = null
      try { fn() } catch { /* ignore already-closed stream */ }
    }
  }
  const notifyOnce = () => {
    if (notifiedTerminal) return
    notifiedTerminal = true
    onTerminal?.()
  }

  onStatus?.('connecting', '')
  void (async () => {
    try {
      const stop = await evalApi.streamRun(runId, (raw) => {
        if (disposed || streamClosed) return
        const ev = normalizeStreamEvent(raw)
        if (ev.type === 'snapshot' && ev.detail?.run_id === runId) {
          if (onSnapshot?.(ev.detail) === false) return
          const live = isLiveRun(ev.detail)
          onStatus?.(live ? 'live' : 'completed', '')
          if (!live) { closeStream(); notifyOnce() }
        } else if (ev.type === 'complete') {
          onStatus?.('completed', '')
          closeStream()
          notifyOnce()
        } else if (ev.type === 'reconnecting') {
          onStatus?.('reconnecting', ev.message)
        } else if (ev.type === 'error') {
          closeStream()
          onStatus?.('error', ev.message)
          onFallbackLoad?.('snapshot')
        }
      })
      if (disposed || streamClosed) {
        if (typeof stop === 'function') {
          try { stop() } catch { /* ignore */ }
        }
      } else {
        unsubscribe = typeof stop === 'function' ? stop : null
      }
    } catch (err) {
      if (disposed || streamClosed) return
      closeStream()
      onStatus?.('error', errorText(err))
      onFallbackLoad?.('snapshot')
    }
  })()

  return () => {
    disposed = true
    closeStream()
  }
}

export function mergeRunSlots(detail, listItem) {
  const report = detail?.view?.report ?? null
  const evidenceByTrial = detail?.view?.trials && typeof detail.view.trials === 'object' ? detail.view.trials : {}
  const progressSlots = detail?.progress?.slots && typeof detail.progress.slots === 'object' ? detail.progress.slots : {}

  const cellLabelById = new Map()
  for (const c of listItem?.cells ?? []) cellLabelById.set(c.cell_id, c.model_name || c.label || c.cell_id)
  for (const c of report?.cells ?? []) if (!cellLabelById.has(c.cell_id)) cellLabelById.set(c.cell_id, c.label || c.cell_id)

  const slotMap = new Map()
  for (const cell of report?.cells ?? []) {
    const cellLabel = cellLabelById.get(cell.cell_id) || cell.label || cell.cell_id
    for (const slot of cell.slots ?? []) {
      const key = `${cell.cell_id}::${slot.case_id}::${slot.trial_index}`
      const latest = slot.latest ?? null
      const trialId = latest?.trial_id ?? null
      const evidence = trialId ? evidenceByTrial[trialId] ?? null : null
      const unmet = (slot.verdicts ?? []).filter((v) => {
        const cls = classifyVerdictOutcome(v.kind, v.provider_reason)
        return cls === 'fail' || cls === 'not_evidence'
      }).length
      slotMap.set(key, {
        key,
        cell_id: cell.cell_id,
        cell_label: cellLabel,
        case_id: slot.case_id,
        trial_index: slot.trial_index,
        attempt: latest?.attempt ?? slot.attempts ?? 0,
        trial_id: trialId,
        session_id: latest?.session_id ?? evidence?.session_id,
        trial_node_did: latest?.trial_node_did ?? evidence?.trial_node_did,
        status: slot.class || 'planned',
        active: false,
        stage_id: null,
        score_bp: typeof slot.score_bp === 'number' ? slot.score_bp : null,
        input_tokens: latest?.usage?.input_tokens ?? evidence?.live?.input_tokens ?? null,
        output_tokens: latest?.usage?.output_tokens ?? evidence?.live?.output_tokens ?? null,
        elapsed_secs: evidence?.live?.elapsed_secs ?? null,
        model_turns: evidence?.live?.model_turns ?? null,
        tool_calls: evidence?.live?.tool_calls ?? null,
        last_tool: evidence?.live?.last_tool?.tool_name ?? null,
        unmet_count: unmet,
      })
    }
  }

  const runIsActive = detail ? (detail.active ?? isLiveRun(detail)) : isLiveRun(listItem)
  if (runIsActive) {
    for (const [slotKey, inflight] of Object.entries(progressSlots)) {
      if (!inflight || typeof inflight !== 'object') continue
      const key = `${inflight.cell_id}::${inflight.case_id}::${inflight.trial_index}`
      const existing = slotMap.get(key)
      const live = inflight.live ?? null
      const nextAttempt = inflight.attempt ?? existing?.attempt ?? 1
      const trialId = inflight.trial_id || slotKey
      const sameAttempt = existing && existing.attempt === nextAttempt && trialId === existing.trial_id
      slotMap.set(key, {
        key,
        cell_id: inflight.cell_id,
        cell_label: cellLabelById.get(inflight.cell_id) || inflight.cell_id,
        case_id: inflight.case_id,
        trial_index: inflight.trial_index ?? 0,
        attempt: nextAttempt,
        trial_id: trialId || null,
        session_id: inflight.session_id ?? (sameAttempt ? existing.session_id : undefined),
        trial_node_did: inflight.trial_node_did ?? (sameAttempt ? existing.trial_node_did : undefined),
        status: 'running',
        active: true,
        stage_id: inflight.stage_id ?? null,
        score_bp: sameAttempt ? (existing.score_bp ?? null) : null,
        input_tokens: live?.input_tokens ?? (sameAttempt ? existing.input_tokens : null) ?? null,
        output_tokens: live?.output_tokens ?? (sameAttempt ? existing.output_tokens : null) ?? null,
        elapsed_secs: live?.elapsed_secs ?? (sameAttempt ? existing.elapsed_secs : null) ?? null,
        model_turns: live?.model_turns ?? (sameAttempt ? existing.model_turns : null) ?? null,
        tool_calls: live?.tool_calls ?? (sameAttempt ? existing.tool_calls : null) ?? null,
        last_tool: live?.last_tool?.tool_name ?? (sameAttempt ? existing.last_tool : null) ?? null,
        unmet_count: sameAttempt ? (existing.unmet_count ?? 0) : 0,
      })
    }
  }

  const rank = (row) => (row.active ? 0 : row.status === 'fail' ? 1 : row.status === 'not_evidence' ? 2 : row.status === 'planned' ? 3 : row.status === 'pass' ? 4 : 5)
  const rows = Array.from(slotMap.values()).sort(
    (a, b) =>
      rank(a) - rank(b) ||
      String(a.case_id ?? '').localeCompare(String(b.case_id ?? '')) ||
      String(a.cell_id ?? '').localeCompare(String(b.cell_id ?? '')) ||
      (a.trial_index ?? 0) - (b.trial_index ?? 0),
  )

  const counts = {
    planned: Math.max(rows.length, listItem?.slots?.planned ?? 0),
    active: rows.filter((r) => r.active).length,
    passed: rows.filter((r) => !r.active && r.status === 'pass').length,
    failed: rows.filter((r) => !r.active && r.status === 'fail').length,
    not_evidence: rows.filter((r) => !r.active && r.status === 'not_evidence').length,
    open: rows.filter((r) => !r.active && r.status === 'planned').length,
  }
  // During a live run the progress feed can precede the first report. An
  // inflight-only snapshot must not turn recorded list outcomes back to zero.
  if (!report?.cells?.some((c) => c.slots?.length) && listItem?.slots) {
    counts.passed = listItem.slots.passed ?? 0
    counts.failed = listItem.slots.failed ?? 0
    counts.not_evidence = listItem.slots.not_evidence ?? 0
    counts.open = listItem.slots.open ?? 0
  }

  let totalIn = 0
  let totalOut = 0
  let hasTokens = false
  for (const r of rows) {
    if (typeof r.input_tokens === 'number') { totalIn += r.input_tokens; hasTokens = true }
    if (typeof r.output_tokens === 'number') { totalOut += r.output_tokens; hasTokens = true }
  }
  if (!hasTokens && listItem?.cells) {
    for (const c of listItem.cells) {
      if (typeof c.input_tokens === 'number') { totalIn += c.input_tokens; hasTokens = true }
      if (typeof c.output_tokens === 'number') { totalOut += c.output_tokens; hasTokens = true }
    }
  }
  return { rows, counts, tokens: { input: hasTokens ? totalIn : null, output: hasTokens ? totalOut : null } }
}

export function filterTrialRows(rows = [], filter = 'all') {
  if (filter === 'active') return rows.filter((r) => r.active)
  if (filter === 'failed') return rows.filter((r) => !r.active && r.status === 'fail')
  if (filter === 'passed') return rows.filter((r) => !r.active && r.status === 'pass')
  if (filter === 'not_evidence') return rows.filter((r) => !r.active && r.status === 'not_evidence')
  return rows
}

export function buildBaselineFromRun(run, detail, defTags = []) {
  if (!run || run.status !== 'completed') return { ok: false, error: 'Only completed runs can be pinned as a baseline.' }
  const cells = Array.isArray(run.cells) ? run.cells : []
  if (cells.length !== 1) return { ok: false, error: 'Pinning a baseline requires a single-cell run with per-model trial counts.' }
  const cell = cells[0]
  const reportCell = detail?.view?.report?.cells?.find((c) => c.cell_id === cell.cell_id) ?? null
  const passed = reportCell?.counts ? (reportCell.counts.pass ?? 0) : (run.slots?.passed ?? 0)
  const scored = reportCell?.counts ? (reportCell.counts.pass ?? 0) + (reportCell.counts.fail ?? 0) : (run.slots?.scored ?? 0)
  if (scored < 1) return { ok: false, error: 'Run has no scored trials to pin.' }
  const category = normalizeSuiteCategory(run.definition_id, defTags)
  const modelId = cell.model_name || cell.inference_profile_id || cell.cell_id
  const split = run.split || 'validation'
  const inputTokens = reportCell?.usage?.input_tokens ?? cell.input_tokens
  const outputTokens = reportCell?.usage?.output_tokens ?? cell.output_tokens
  return {
    ok: true,
    payload: {
      baseline_id: `run:${run.run_id}:${cell.cell_id}`,
      model_id: modelId,
      model_label: cell.label && cell.label !== modelId ? `${modelId} (${cell.label})` : modelId,
      model_family: 'Pinned Run',
      checkpoint: '',
      suite_id: run.definition_id,
      suite_category: category,
      split,
      pass_rate_bp: Math.round((passed / scored) * 10000),
      passed_trials: passed,
      total_trials: scored,
      ...(Number.isInteger(inputTokens) && inputTokens >= 0 ? { input_tokens: inputTokens } : {}),
      ...(Number.isInteger(outputTokens) && outputTokens >= 0 ? { output_tokens: outputTokens } : {}),
      recorded_at: run.created_at || new Date().toISOString(),
      notes: `Pinned from EvalRun ${run.run_id} (v${run.comparability_version ?? 1})`,
    },
  }
}

export function buildOptimisticRunItem(receipt, request, definitions = [], profiles = []) {
  const def = (definitions ?? []).find((d) => d.definition_id === receipt.definition_id)
  const profById = new Map((profiles ?? []).map((p) => [p.profile_id, p]))
  return {
    run_id: receipt.run_id,
    definition_id: receipt.definition_id,
    definition_title: def?.title ?? null,
    comparability_version: def?.comparability_version ?? 1,
    split: request?.split || 'validation',
    created_at: new Date().toISOString(),
    status: receipt.status || 'running',
    active: true,
    slots: { planned: receipt.planned_slots ?? 0, scored: 0, passed: 0, failed: 0, not_evidence: 0, open: receipt.planned_slots ?? 0, abandoned: 0, unknown: 0 },
    headline_bp: null,
    cells: (request?.cells ?? []).map((c) => ({
      cell_id: c.cell_id,
      label: c.label || c.cell_id,
      inference_profile_id: c.inference_profile_id,
      model_name: profById.get(c.inference_profile_id)?.model_name ?? null,
      headline_bp: null,
      input_tokens: null,
      output_tokens: null,
    })),
    divergences: [],
  }
}

const REQUIRED_EVAL_METHODS = [
  'catalog',
  'caseDetail',
  'launch',
  'launchBatch',
  'cancel',
  'listRuns',
  'runDetail',
  'trialDetail',
]

export function hasEvalPort(ctx) {
  const api = ctx?.eval
  return Boolean(api && REQUIRED_EVAL_METHODS.every((m) => typeof api[m] === 'function'))
}

export function supportsNativeTrialTabs(ctx) {
  return typeof ctx?.eval?.openTrialTab === 'function'
}

export async function openTrialTabWithFallback(ctx, target, onInlineFallback) {
  let error = ''
  if (typeof ctx?.eval?.openTrialTab === 'function') {
    try {
      await ctx.eval.openTrialTab(target)
      return { via: 'tab', opened: true, error: '' }
    } catch (err) {
      error = errorText(err)
    }
  }
  onInlineFallback?.(target)
  return { via: 'inline', opened: true, error }
}

export async function openActiveTrialTabsWithFallback(ctx, targets, onInlineFallback) {
  const valid = (targets ?? []).filter((t) => t?.runId && t?.trialId)
  if (valid.length === 0) return { via: 'none', count: 0, error: '' }
  if (typeof ctx?.eval?.openTrialTabs === 'function') {
    try {
      const res = await ctx.eval.openTrialTabs(valid)
      const opened = typeof res?.opened === 'number' ? res.opened : 0
      if (opened > 0) return { via: 'tabs', count: opened, error: '' }
      onInlineFallback?.(valid[0])
      return { via: 'inline', count: 1, error: 'Native trial tab cap reached; opened inline inspector.' }
    } catch (err) {
      onInlineFallback?.(valid[0])
      return { via: 'inline', count: 1, error: errorText(err) }
    }
  }
  if (typeof ctx?.eval?.openTrialTab === 'function') {
    let opened = 0
    let error = ''
    for (const target of valid) {
      try {
        await ctx.eval.openTrialTab(target)
        opened += 1
      } catch (err) {
        error = errorText(err)
        break
      }
    }
    if (opened > 0) return { via: 'tabs', count: opened, error }
    onInlineFallback?.(valid[0])
    return { via: 'inline', count: 1, error }
  }
  onInlineFallback?.(valid[0])
  return { via: 'inline', count: 1, error: '' }
}

// ---- view ----

function ExecBadge({ execClass }) {
  const info = formatExecutionClass(execClass)
  return jsx(Badge, { variant: info.variant, children: info.label })
}

function ProfileBadges({ profile }) {
  return jsxs('span', {
    className: 'bench-group',
    children: [
      profile.uses_node_oauth
        ? jsx(Badge, { variant: (profile.oauth_accounts_ready ?? 0) > 0 ? 'purple' : 'destructive', children: `OAuth (${profile.oauth_accounts_ready ?? 0} ready)` })
        : profile.auth_kind ? jsx(Badge, { variant: 'outline', children: profile.auth_kind }) : null,
      profile.provider_kind ? jsx(Badge, { variant: 'secondary', children: profile.provider_kind }) : null,
      !profile.enabled ? jsx(Badge, { variant: 'destructive', children: 'Disabled' }) : null,
    ],
  })
}

function FilterButtons({ options, value, onChange }) {
  return jsx('div', {
    className: 'bench-group',
    children: options.map(([val, label]) =>
      jsx(Button, { size: 'sm', 'aria-pressed': value === val, variant: value === val ? 'secondary' : 'outline', onClick: () => onChange(val), children: label }, val),
    ),
  })
}

export function orderedRows(rows, sort) {
  if (!sort) return rows
  const { key, desc } = sort
  const compare = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })
  return [...rows].sort((a, b) => {
    const x = a[key], y = b[key]
    if (x == null || y == null) return Number(x == null) - Number(y == null)
    const order = typeof x === 'number' && typeof y === 'number' ? x - y : compare.compare(String(x), String(y))
    return desc ? -order : order
  })
}

function useOrderedRows(rows) {
  const [sort, setSort] = useState(null)
  const ordered = useMemo(() => orderedRows(rows, sort), [rows, sort])
  return { ordered, sort, setSort }
}

function ResultTable({ label, columns, order, rowKey, empty, kind }) {
  const { ordered, sort, setSort } = order
  if (!ordered.length) return jsx('div', { className: 'bench-run-empty', role: 'status', children: empty })
  return jsxs('div', { className: 'bench-stack', children: [
    jsxs('label', { className: 'bench-compact-order', children: [
      'Sort by', jsxs('select', { value: sort ? sort.key + (sort.desc ? ':desc' : ':asc') : '', onChange: (event) => {
        const [key, direction] = event.target.value.split(':')
        setSort(key ? { key, desc: direction === 'desc' } : null)
      }, children: [
        jsx('option', { value: '', children: 'Default order' }),
        ...columns.filter((col) => col.sortable !== false).flatMap(({ key, label }) => [
          jsx('option', { value: key + ':asc', children: label + ' · ascending' }, key + ':asc'),
          jsx('option', { value: key + ':desc', children: label + ' · descending' }, key + ':desc'),
        ]),
      ] }),
    ] }),
    jsx('div', { className: `bench-table-frame bench-table-${kind}`, tabIndex: 0, role: 'region', 'aria-label': label,
    children: jsxs('table', { className: 'bench-results', 'aria-label': label, role: 'table', children: [
      jsx('thead', { role: 'rowgroup', children: jsx('tr', { role: 'row', children: columns.map(({ key, label: title, align, width, sortable = true }) => {
        const current = sort?.key === key
        return jsx('th', { role: 'columnheader', scope: 'col', 'aria-sort': current ? (sort.desc ? 'descending' : 'ascending') : undefined, style: { textAlign: align || 'left', width },
          children: !sortable ? title : jsxs('button', { type: 'button', className: 'bench-sort',
            onClick: () => setSort(current ? sort.desc ? null : { key, desc: true } : { key, desc: false }),
            children: [title, jsx('span', { 'aria-hidden': true, children: current ? sort.desc ? ' ↓' : ' ↑' : ' ↕' })],
          }),
        }, key)
      }) }) }),
      jsx('tbody', { role: 'rowgroup', children: ordered.map((row) => jsx('tr', { role: 'row', className: row.active ? 'bench-active-row' : undefined, children:
        columns.map(({ key, label: title, align, render }) => jsxs('td', { role: 'cell', className: align === 'right' ? 'bench-numeric' : undefined, children: [
          jsx('span', { className: 'bench-cell-caption', children: title }),
          jsx('div', { className: 'bench-cell-value', children: render ? render(row[key], row) : row[key] ?? '—' }),
        ] }, key)),
      }, row[rowKey])) }),
    ] }),
    }),
  ] })
}
function ComparisonView({ scorecard, source, onSource, split, onSplit, search, onSearch, onFilterToRuns, baselinesQ, onNewRun }) {
  const [suiteId, setSuiteId] = useState('')
  const currentSuite = scorecard.suites.find((s) => s.id === suiteId)
  const rows = scorecard.rows.flatMap((row) => {
    const cell = currentSuite ? row.cells[currentSuite.id] : { ...row, passRateBp: row.overallPassRateBp, headlineBp: row.overallHeadlineBp }
    return cell ? [{ ...cell, tokenCount: cell.inputTokens == null && cell.outputTokens == null ? null : (cell.inputTokens ?? 0) + (cell.outputTokens ?? 0), key: row.key, label: row.label, checkpoint: row.checkpoint, source: row.source, split: row.split }] : []
  }).sort((a, b) => a.label.localeCompare(b.label))
  const order = useOrderedRows(rows)
  const columns = [
    { key: 'label', label: 'Model', render: (value, row) => jsxs('div', { children: [jsx('strong', { children: value }), row.checkpoint ? jsx('div', { className: 'bench-muted', children: row.checkpoint }) : null] }) },
    { key: 'source', label: 'Source', render: (value, row) => jsxs('div', { children: [value === 'live' ? 'Node run' : 'Pinned baseline', split === 'all' ? jsx('div', { className: 'bench-muted', children: row.split }) : null] }) },
    { key: 'passRateBp', label: 'Pass rate', align: 'right', render: formatPassRate },
    { key: 'passedTrials', label: 'Passed / scored', align: 'right', render: (_v, row) => row.trialsKnown ? `${row.passedTrials} / ${row.totalTrials}` : '—' },
    { key: 'headlineBp', label: 'Mean score', align: 'right', render: formatPassRate },
    { key: 'tokenCount', label: 'Tokens', align: 'right', render: (_v, row) => formatTokens(row.inputTokens, row.outputTokens) },
    { key: 'runIds', label: 'Runs', sortable: false, render: (ids, row) => row.source === 'live' && ids?.length ? jsx(Button, {
      size: 'xs', variant: 'outline', onClick: () => onFilterToRuns({ runIds: ids, modelLabel: row.label, suiteLabel: currentSuite?.label }), children: `View ${ids.length} ${ids.length === 1 ? 'run' : 'runs'}`,
    }) : '—' },
  ]
  return jsxs('div', { className: 'bench-stack', children: [
    jsxs('div', { className: 'bench-row', children: [jsx('span', { className: 'bench-muted', children: 'Completed runs and pinned baselines. A dash means the metric wasn’t recorded.' }), jsx(LastUpdated, { at: baselinesQ.updatedAt, loading: baselinesQ.loading })] }),
    baselinesQ.error ? jsx(ErrorState, { title: 'Could not load baselines', message: errorText(baselinesQ.error), onRetry: baselinesQ.refresh }) : null,
    jsxs('div', { className: 'bench-run-controls bench-comparison-controls', children: [
      jsxs('label', { className: 'bench-field', children: ['Model', jsx(Input, { value: search, onChange: (e) => onSearch(e.target.value), placeholder: 'Search models…' })] }),
      jsx(Select, { label: 'Suite', value: currentSuite?.id || '__all', onChange: setSuiteId, options: [{ value: '__all', label: 'All suites' }, ...scorecard.suites.map((s) => ({ value: s.id, label: s.label }))] }),
      jsx(Select, { label: 'Split', value: split, onChange: onSplit, options: [{ value: 'validation', label: 'Validation' }, { value: 'train', label: 'Train' }, { value: 'all', label: 'All splits' }] }),
      jsx(Select, { label: 'Source', value: source, onChange: onSource, options: [{ value: 'all', label: 'All sources' }, { value: 'live', label: 'Node runs' }, { value: 'baselines', label: 'Pinned baselines' }] }),
    ] }),
    rows.length ? jsx(ResultTable, { label: 'Model comparison', kind: 'comparison', columns, order, rowKey: 'key' }) : baselinesQ.loading ? jsx(LoadingState, { label: 'Loading results…' }) : jsx(EmptyState, {
      title: 'No matching results', message: 'Try a different suite or split, or start a new run.', action: onNewRun ? jsx(Button, { size: 'sm', variant: 'outline', onClick: onNewRun, children: 'New Run' }) : null,
    }),
  ] })
}

function CaseInspectorPanel({ ctx, nodeDid, selectedDef, selectedCasePreview, profiles, defaultProfileId, launching, onQuickLaunchSingleCase, onAddToLauncher }) {
  const [detail, setDetail] = useState(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [retry, setRetry] = useState(0)
  const [quickProfileId, setQuickProfileId] = useState(defaultProfileId || '')
  const reqGen = useRef(0)

  const definitionId = selectedDef?.definition_id ?? ''
  const caseId = selectedCasePreview?.case_id ?? ''

  useEffect(() => { setQuickProfileId(defaultProfileId || '') }, [defaultProfileId, nodeDid])

  useEffect(() => {
    const mine = ++reqGen.current
    setDetail(null)
    setError('')
    if (!definitionId || !caseId || !hasEvalPort(ctx)) { setLoading(false); return }
    setLoading(true)
    void (async () => {
      try {
        const res = await ctx.eval.caseDetail(definitionId, caseId)
        if (mine !== reqGen.current || nodeDid !== resolveDataNodeDid(ctx)) return
        if ((res?.definition_id && res.definition_id !== definitionId) || (res?.case_id && res.case_id !== caseId) || (res?.node_did && res.node_did !== nodeDid)) throw new Error('The case details do not match this selection.')
        setDetail(res)
      } catch (err) {
        if (mine === reqGen.current) { setDetail(null); setError(errorText(err)) }
      } finally {
        if (mine === reqGen.current) setLoading(false)
      }
    })()
    return () => { reqGen.current++ }
  }, [ctx, definitionId, caseId, nodeDid, retry])

  if (!selectedDef || !selectedCasePreview) {
    return jsx(EmptyState, { title: 'Pick any case to inspect', message: 'Select a case to read its prompt, fixtures, continuations and checks.' })
  }

  const enabledProfiles = (profiles ?? []).filter((p) => p.enabled)
  const nonOauthDefault = enabledProfiles.find((p) => !p.uses_node_oauth) ?? null
  const chosenProfile = enabledProfiles.find((p) => p.profile_id === quickProfileId) ?? nonOauthDefault ?? enabledProfiles[0] ?? null

  const runOneAndWatch = async () => {
    if (!chosenProfile) { toast.error('No enabled inference profile is configured on this node.'); return }
    await onQuickLaunchSingleCase(selectedDef, selectedCasePreview, chosenProfile)
  }

  return jsxs('div', {
    className: 'bench-stack',
    children: [
      jsxs(Card, {
        children: [
          jsx(CardHeader, {
            children: jsxs('div', {
              className: 'bench-row',
              children: [
                jsxs('div', {
                  children: [
                    jsx(CardTitle, { children: jsxs('span', { className: 'bench-mono', children: [definitionId, ' / ', caseId] }) }),
                    jsx(CardDescription, { children: selectedDef.title || 'Eval case specification and grading criteria' }),
                  ],
                }),
                jsxs('div', {
                  className: 'bench-group',
                  children: [
                    enabledProfiles.length > 0
                      ? jsx(Select, {
                          label: 'Quick Run Profile',
                          value: chosenProfile?.profile_id || '',
                          onChange: setQuickProfileId,
                          options: enabledProfiles.map((p) => ({ value: p.profile_id, label: `${p.display_name || p.model_name}${p.uses_node_oauth ? ' [OAuth]' : ''}` })),
                        })
                      : null,
                    jsx(Button, { size: 'sm', variant: 'brand', disabled: launching || selectedDef.host_bash || selectedCasePreview.split === 'held_out' || !chosenProfile || (chosenProfile.uses_node_oauth && !chosenProfile.oauth_accounts_ready), onClick: () => void runOneAndWatch(), children: launching ? 'Launching…' : 'Run 1 Trial & Watch Live' }),
                    jsx(Button, { size: 'sm', variant: 'outline', disabled: launching, onClick: () => onAddToLauncher(definitionId, caseId), children: 'Configure in Launcher' }),
                  ],
                }),
              ],
            }),
          }),
          jsxs(CardContent, {
            children: [
              selectedDef.host_bash ? jsx('div', { className: 'bench-banner bench-banner-warn', style: { marginBottom: 10 }, children: 'This suite uses host_bash and cannot be launched over HTTP. Run it from the CLI.' }) : null,
              chosenProfile?.uses_node_oauth ? jsx('div', { className: 'bench-banner bench-banner-warn', style: { marginBottom: 10 }, children: 'OAuth subscription profile selected: Desktop shell will prompt for native confirmation before launch.' }) : null,
              jsxs(Grid, {
                minWidth: 160,
                children: [
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Execution Class' }), jsx(ExecBadge, { execClass: detail?.execution_class ?? selectedCasePreview.execution_class }), (detail?.execution_class_reason ?? selectedCasePreview.execution_class_reason) ? jsx('div', { className: 'bench-muted', children: detail?.execution_class_reason ?? selectedCasePreview.execution_class_reason }) : null] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Split & Reducer' }), jsx('span', { className: 'bench-mono', children: `${detail?.split ?? selectedCasePreview.split} · ${detail?.reducer ?? '—'}` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Stages & Checks' }), jsx('span', { children: `${selectedCasePreview.stage_count ?? '—'} stages · ${selectedCasePreview.acceptance_check_count ?? '—'} acceptance · ${selectedCasePreview.development_check_count ?? '—'} development` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Tags' }), jsx('div', { className: 'bench-group', children: (detail?.tags ?? selectedDef.tags ?? []).length ? [...new Set(detail?.tags ?? selectedDef.tags)].map((t) => jsx(Badge, { variant: 'outline', children: t }, t)) : jsx(Fact, {}) })] }),
                ],
              }),
            ],
          }),
        ],
      }),

      loading ? jsx(LoadingState, { label: 'Loading case details…' }) : null,
      error ? jsx(ErrorState, { title: 'Could not load case detail', message: error, onRetry: () => setRetry((n) => n + 1) }) : null,

      detail
        ? jsxs('div', {
            className: 'bench-stack',
            children: [
              detail.goal && Object.keys(detail.goal).length > 0
                ? jsxs(Card, { children: [jsx(CardHeader, { children: jsx(CardTitle, { children: 'Goal Budgets' }) }), jsx(CardContent, { children: jsx('pre', { className: 'bench-code', children: prettyJson(detail.goal) }) })] })
                : null,
              detail.definition_fixtures != null || detail.case_fixtures != null
                ? jsxs(Card, {
                    children: [
                      jsxs(CardHeader, { children: [jsx(CardTitle, { children: 'Fixtures' }), jsx(CardDescription, { children: 'Exact definition_fixtures and case_fixtures seeded before stage 1.' })] }),
                      jsxs(CardContent, {
                        children: [
                          detail.definition_fixtures != null ? jsxs('div', { style: { marginBottom: detail.case_fixtures != null ? 10 : 0 }, children: [jsx('div', { className: 'bench-label', children: 'definition_fixtures' }), jsx('pre', { className: 'bench-code', children: prettyJson(detail.definition_fixtures) })] }) : null,
                          detail.case_fixtures != null ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'case_fixtures' }), jsx('pre', { className: 'bench-code', children: prettyJson(detail.case_fixtures) })] }) : null,
                        ],
                      }),
                    ],
                  })
                : null,
              jsxs(Card, {
                children: [
                  jsxs(CardHeader, { children: [jsx(CardTitle, { children: `Stages & Check Criteria (${detail.stages?.length ?? 0})` }), jsx(CardDescription, { children: 'Exact prompts, seeds, continuation loops, and grading assertions.' })] }),
                  jsx(CardContent, {
                    children: jsx('div', {
                      className: 'bench-stack',
                      children: (detail.stages ?? []).map((stage, idx) =>
                        jsxs('div', {
                          className: 'bench-stage',
                          children: [
                            jsxs('div', {
                              className: 'bench-row',
                              children: [
                                jsxs('div', { className: 'bench-group', children: [jsx(Badge, { variant: 'secondary', children: `Stage ${idx + 1}` }), jsx('strong', { className: 'bench-mono', children: stage.stage_id })] }),
                                jsxs('div', {
                                  className: 'bench-group',
                                  children: [
                                    stage.expect_fire ? jsx(Badge, { variant: 'outline', children: 'expect_fire' }) : null,
                                    stage.settle ? jsx(Badge, { variant: 'outline', children: 'settle' }) : null,
                                    stage.review_previous ? jsx(Badge, { variant: 'outline', children: 'review_previous' }) : null,
                                    stage.deadline_secs != null ? jsx(Badge, { variant: 'outline', children: `deadline ${stage.deadline_secs}s` }) : null,
                                  ],
                                }),
                              ],
                            }),
                            stage.prompt ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Outcome Prompt' }), jsx('pre', { className: 'bench-code', children: stage.prompt })] }) : null,
                            stage.seed ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: `Seed Document (${stage.seed.collection})` }), jsx('pre', { className: 'bench-code', children: prettyJson(stage.seed.document) })] }) : null,
                            stage.continuation ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: `Stage Continuation (max ${stage.continuation.max}, until: ${stage.continuation.until})` }), jsx('pre', { className: 'bench-code', children: stage.continuation.prompt })] }) : null,
                            jsxs('div', {
                              children: [
                                jsx('div', { className: 'bench-label', children: `Checks (${stage.checks?.length ?? 0})` }),
                                (stage.checks ?? []).length === 0
                                  ? jsx('div', { className: 'bench-muted', children: 'No assertions on this stage.' })
                                  : jsx('div', {
                                      className: 'bench-stack',
                                      children: stage.checks.map((chk, cIdx) =>
                                        jsxs('div', {
                                          className: 'bench-check',
                                          children: [
                                            jsxs('div', {
                                              className: 'bench-row',
                                              children: [
                                                jsx('strong', { className: 'bench-mono', children: chk.check }),
                                                jsxs('div', { className: 'bench-group', children: [jsx(Badge, { variant: chk.tier === 'acceptance' ? 'brand' : 'secondary', children: chk.tier }), jsx(Badge, { variant: 'outline', children: `weight ${chk.weight}` })] }),
                                              ],
                                            }),
                                            chk.params != null ? jsx('pre', { className: 'bench-code', children: prettyJson(chk.params, 2000) }) : null,
                                          ],
                                        }, `${stage.stage_id}-${chk.check}-${cIdx}`),
                                      ),
                                    }),
                              ],
                            }),
                            stage.captures?.length ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Captures' }), jsx('pre', { className: 'bench-code', children: prettyJson(stage.captures, 2000) })] }) : null,
                          ],
                        }, stage.stage_id),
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

function emptyCatalogBrowser() {
  return {
    view: 'cases', by: 'suite', group: '', definition: '', caseKey: '', search: '', split: 'all', executionClass: 'all', sort: null,
    columns: { suite: true, category: false, split: true, execution: true, tags: false, stages: true, checks: true, acceptance: false, development: false },
  }
}

function suiteGroup(def) {
  const category = normalizeSuiteCategory(def.definition_id, def.tags)
  const known = BENCH_SUITES.find((s) => s.id === category)
  const tagged = def.tags?.some((tag) => /^suite:\s*\S/i.test(tag))
  const key = known || tagged ? `suite:${category}` : `definition:${def.definition_id}`
  const label = known?.label || (tagged ? category.replace(/-/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase()) : shortSuiteTitle(def.title, def.definition_id))
  return { key, label }
}

function catalogTags(def) {
  return [...new Set((def.tags ?? []).map((t) => t.trim()).filter((t) => t && !/^suite:/i.test(t)))]
}

// Group only the catalog's visible previews. A definition can contribute to
// several groups, but each group keeps its own filtered cases and launch IDs.
export function groupCatalog(definitions, by = 'suite') {
  const groups = new Map()
  for (const def of definitions) {
    const membership = new Map()
    const add = (key, label, cases) => membership.set(key, { label, cases })
    if (by === 'split' || by === 'class') {
      for (const c of def.filteredCases) {
        const split = c.split || 'unknown'
        const cls = formatExecutionClass(c.execution_class)
        const key = by === 'split' ? `split:${split}` : `class:${cls.key}`
        const label = by === 'split' ? split[0].toUpperCase() + split.slice(1) : cls.key === 'multi_node' ? 'Multi-Node' : cls.label
        if (!membership.has(key)) add(key, label, [])
        membership.get(key).cases.push(c)
      }
    } else if (by === 'tag') {
      const tags = catalogTags(def)
      for (const tag of tags) add(`tag:${tag}`, tag, def.filteredCases)
      if (!tags.length) add('untagged', 'Untagged', def.filteredCases)
    } else if (by === 'definition') {
      add(def.definition_id, shortSuiteTitle(def.title, def.definition_id), def.filteredCases)
    } else {
      const suite = suiteGroup(def)
      add(suite.key, suite.label, def.filteredCases)
    }
    for (const [key, { label, cases }] of membership) {
      if (!groups.has(key)) groups.set(key, { key, label, definitions: [], count: 0, splits: new Map() })
      const g = groups.get(key)
      g.definitions.push({ ...def, filteredCases: cases })
      g.count += cases.length
      for (const c of cases) g.splits.set(c.split, (g.splits.get(c.split) || 0) + 1)
    }
  }
  return [...groups.values()].sort((a, b) => a.label.localeCompare(b.label, undefined, { numeric: true }))
}

const caseCount = (n) => `${n} ${n === 1 ? 'case' : 'cases'}`
const suiteCount = (n) => `${n} ${n === 1 ? 'suite' : 'suites'}`
const groupTypes = [
  { value: 'suite', label: 'Suite' }, { value: 'split', label: 'Split' },
  { value: 'class', label: 'Execution class' }, { value: 'tag', label: 'Tag' },
]

function CatalogCards({ groups, by, onOpen, restore }) {
  const previous = useRef(null)
  useEffect(() => { previous.current?.focus() }, [])
  return jsx('div', { className: 'bench-catalog-grid', children: groups.map((g) => {
    const def = g.definitions[0]
    const single = (by === 'suite' || by === 'definition') && g.definitions.length === 1
    const description = single ? by === 'definition' ? def.definition_id : (def.title || def.definition_id).replace(/^[^:—–]+(?:[:—–]\s+)/, '')
      : g.definitions.slice(0, 3).map((d) => shortSuiteTitle(d.title, d.definition_id)).join(' · ') + (g.definitions.length > 3 ? ' …' : '')
    const caption = by === 'split' ? suiteCount(g.definitions.length) : [
      !single ? suiteCount(g.definitions.length) : null,
      ...[...g.splits].map(([split, n]) => `${n} ${split || 'unspecified'}`),
    ].filter(Boolean).join(' · ')
    return jsxs('button', {
      type: 'button', className: 'bench-catalog-card', ref: g.key === restore ? previous : undefined,
      onClick: () => onOpen(g), children: [
        jsxs('span', { className: 'bench-card-heading', children: [jsx('strong', { children: g.label }), jsx('span', { className: 'bench-card-count', children: caseCount(g.count) }), jsx('span', { 'aria-hidden': true, children: '›' })] }),
        description && description.toLowerCase() !== g.label.toLowerCase() ? jsx('span', { className: 'bench-card-copy', children: description }) : null,
        jsx('span', { className: 'bench-muted', children: caption || 'No visible cases' }),
      ],
    }, g.key)
  }) })
}

// Build the sheet from visible previews, not group memberships (tags overlap).
// Case IDs are only unique inside their definition.
export function catalogRows(definitions) {
  return definitions.flatMap((def) => {
    const suite = shortSuiteTitle(def.title, def.definition_id)
    const category = suiteGroup(def).label
    const tags = catalogTags(def).join(', ') || null
    return def.filteredCases.map((preview) => {
      const acceptance = preview.acceptance_check_count
      const development = preview.development_check_count
      return {
        key: JSON.stringify([def.definition_id, preview.case_id]), def, preview,
        name: preview.case_id.replace(/[_-]+/g, ' '), suite, category, tags,
        split: preview.split, execution: formatExecutionClass(preview.execution_class).label,
        stages: preview.stage_count, acceptance, development,
        checks: Number.isInteger(acceptance) && Number.isInteger(development) ? acceptance + development : null,
      }
    })
  })
}

const caseColumns = [
  { key: 'suite', label: 'Suite', width: 164 },
  { key: 'category', label: 'Category', width: 140 },
  { key: 'split', label: 'Split', width: 96 },
  { key: 'execution', label: 'Execution class', width: 134 },
  { key: 'tags', label: 'Tags', width: 125 },
  { key: 'stages', label: 'Stages', align: 'right', width: 80 },
  { key: 'checks', label: 'Checks', align: 'right', width: 82 },
  { key: 'acceptance', label: 'Acceptance', align: 'right', width: 110 },
  { key: 'development', label: 'Dev checks', align: 'right', width: 104 },
]

function CatalogCases({ definitions, scoped, browser, change, ctx, nodeDid, profiles, launching, onLaunchSuite, onQuickLaunchSingleCase, onAddToLauncher }) {
  const { columns, sort, caseKey } = browser
  const [editing, setEditing] = useState(false)
  const selectedButton = useRef(null)
  const returnKey = useRef('')
  const panel = useRef(null)
  const rows = useMemo(() => catalogRows(definitions), [definitions])
  const ordered = useMemo(() => orderedRows(rows, sort), [rows, sort])
  const index = caseKey ? ordered.findIndex((row) => row.key === caseKey) : -1
  const selected = ordered[index]
  const open = (row) => change({ caseKey: row.key })
  useEffect(() => {
    if (caseKey) {
      panel.current?.focus({ preventScroll: true })
      panel.current?.scrollIntoView({ block: 'start' })
    }
    else if (returnKey.current) {
      selectedButton.current?.focus({ preventScroll: true })
      selectedButton.current?.scrollIntoView({ block: 'nearest' })
    }
  }, [caseKey])

  if (caseKey) return jsxs('section', { className: 'bench-stack bench-case-panel', ref: panel, tabIndex: -1, 'aria-label': 'Case inspector', children: [
    jsxs('div', { className: 'bench-row', children: [
      jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => { returnKey.current = caseKey; change({ caseKey: '' }) }, children: '← Back to cases' }),
      selected ? jsxs('div', { className: 'bench-group', children: [
        jsx('span', { className: 'bench-muted', children: `${index + 1} of ${ordered.length}` }),
        jsx(Button, { size: 'sm', variant: 'outline', disabled: index === 0, onClick: () => open(ordered[index - 1]), children: 'Previous case' }),
        jsx(Button, { size: 'sm', variant: 'outline', disabled: index === ordered.length - 1, onClick: () => open(ordered[index + 1]), children: 'Next case' }),
      ] }) : null,
    ] }),
    selected ? jsx(CaseInspectorPanel, {
      ctx, nodeDid, selectedDef: selected.def, selectedCasePreview: selected.preview, profiles,
      defaultProfileId: profiles.find((p) => p.enabled && !p.uses_node_oauth)?.profile_id ?? '',
      launching, onQuickLaunchSingleCase, onAddToLauncher,
    }, JSON.stringify([nodeDid, caseKey])) : jsx(EmptyState, { title: 'Case no longer available', message: 'Return to the list and select a visible case.' }),
  ] })

  const def = scoped ? definitions[0] : null
  // Use proportional widths so enabling every column cannot collapse Case.
  const name = { key: 'name', label: 'Case', width: 285, render: (value, row) => jsx('button', {
    type: 'button', className: 'bench-case-link', ref: row.key === returnKey.current ? selectedButton : undefined,
    title: [row.def.definition_id, row.preview.case_id, row.preview.stage_previews?.[0]?.preview].filter(Boolean).join(' · '),
    'aria-label': `${value} · ${row.suite} (${row.def.definition_id})`, onClick: () => open(row), children: value,
  }) }
  const visible = [name, ...caseColumns.filter((col) => columns[col.key])]
  const total = visible.reduce((sum, col) => sum + col.width, 0)
  return jsxs('div', { className: 'bench-stack', children: [
    jsxs('div', { className: 'bench-row', children: [
      jsx('span', { className: 'bench-muted', role: 'status', children: [
        caseCount(rows.length), def ? def.definition_id : suiteCount(definitions.length),
        def?.held_out_case_count ? `${def.held_out_case_count} held out` : null,
      ].filter(Boolean).join(' · ') }),
      jsxs('div', { className: 'bench-group', children: [
        def ? def.host_bash ? jsx(Badge, { variant: 'destructive', children: 'CLI only' }) : jsx(Button, { size: 'sm', variant: 'outline', disabled: launching, onClick: () => onLaunchSuite(def.definition_id), children: 'Set up suite run' }) : null,
        jsx(Button, { size: 'sm', variant: 'outline', 'aria-expanded': editing, onClick: () => setEditing(!editing), children: 'Columns' }),
      ] }),
    ] }),
    editing ? jsx('div', { className: 'bench-column-options', role: 'group', 'aria-label': 'Case columns', children:
      caseColumns.map(({ key, label }) => jsxs('label', { children: [
        jsx('input', { type: 'checkbox', checked: columns[key], onChange: () => change({
          columns: { ...columns, [key]: !columns[key] }, sort: sort?.key === key ? null : sort,
        }) }), label,
      ] }, key)) }) : null,
    jsx(ResultTable, { label: 'Eval cases', kind: 'cases', columns: visible.map((col) => ({ ...col, width: (100 * col.width / total) + '%' })),
      order: { ordered, sort, setSort: (value) => change({ sort: value }) }, rowKey: 'key',
      empty: 'No visible cases. Held-out cases are not available to inspect.',
    }),
  ] })
}

function CatalogView({ ctx, nodeDid, catalog, browser, setBrowser, launching, loading, onQuickLaunchSingleCase, onAddToLauncher, onLaunchSuite }) {
  const { view, by, group, definition, caseKey, search, split, executionClass } = browser
  const change = (patch) => setBrowser((prev) => ({ ...prev, ...patch }))
  const definitions = catalog?.definitions ?? []
  const filtered = useMemo(() => filterCatalogDefinitions(definitions, { search, split, executionClass }), [definitions, search, split, executionClass])
  const groups = useMemo(() => view === 'groups' ? groupCatalog(filtered, by) : [], [view, filtered, by])
  const open = groups.find((g) => g.key === group)
  const selectedDef = open?.definitions.find((d) => d.definition_id === definition)
  const nested = group && definition && (by !== 'suite' || open?.definitions.length > 1)
  const inOverview = !!open && !definition
  const shown = useMemo(() => selectedDef ? [selectedDef] : filtered, [selectedDef, filtered])
  const heading = useRef(null)
  const restoreGroup = useRef('')
  const restoreDef = useRef('')
  const activeFilters = !!search || split !== 'all' || executionClass !== 'all'
  const type = groupTypes.find((t) => t.value === by).label
  const tagAvailable = by === 'tag' || definitions.some((d) => catalogTags(d).length)
  const total = filtered.reduce((n, d) => n + d.filteredCases.length, 0)
  useEffect(() => {
    if (group) heading.current?.focus()
  }, [group, definition])
  if (!nodeDid || !hasEvalPort(ctx)) return jsx(EmptyState, { title: 'Eval capability unavailable', message: 'Connect a node that supports evals to browse suites.' })
  if (!definitions.length) return loading ? jsx(LoadingState, { label: 'Loading suites…' }) : jsx(EmptyState, { title: 'No suites installed', message: 'Install an eval suite pack on this node to browse its cases.' })
  const backLabel = by === 'class' ? 'All execution classes' : `All ${type.toLowerCase()}s`
  return jsxs('div', { className: 'bench-stack', children: [
    !group && !caseKey ? jsx('div', { className: 'bench-group', role: 'group', 'aria-label': 'Catalog view', children:
      [['cases', 'All cases'], ['groups', 'Groups']].map(([key, label]) => jsx(Button, {
        size: 'sm', variant: view === key ? 'secondary' : 'ghost', 'aria-pressed': view === key,
        onClick: () => change({ view: key }), children: label,
      }, key)) }) : null,
    group && !caseKey ? jsxs('div', { className: 'bench-group bench-breadcrumb', children: [
      jsx(Button, { variant: 'ghost', size: 'sm', onClick: () => { restoreGroup.current = group; change({ group: '', definition: '', caseKey: '' }) }, children: `← ${backLabel}` }),
      jsx('span', { 'aria-hidden': true, children: '/' }),
      nested ? jsx(Button, { variant: 'ghost', size: 'sm', onClick: () => { restoreDef.current = definition; change({ definition: '', caseKey: '' }) }, children: open?.label || 'Suites in group' }) : null,
      nested ? jsx('span', { 'aria-hidden': true, children: '/' }) : null,
      jsx('h2', { className: 'bench-detail-title', ref: heading, tabIndex: -1, children: nested && selectedDef ? shortSuiteTitle(selectedDef.title, definition) : open?.label || 'No matches in this group' }),
      jsx('span', { className: 'bench-muted', children: caseCount(definition ? selectedDef?.filteredCases.length ?? 0 : open?.count ?? 0) }),
    ] }) : null,
    !caseKey ? jsxs('div', { className: 'bench-run-controls bench-catalog-controls', children: [
      jsxs('label', { className: 'bench-field', children: [definition ? 'Search this suite' : group ? 'Search this group' : 'Search all suites', jsx(Input, { value: search, onChange: (e) => change({ search: e.target.value }), placeholder: 'Search suites, cases, prompts…' })] }),
      !group && view === 'groups' ? jsxs('div', { className: 'bench-field', children: ['Group by', jsx(Select, { label: 'Group by', value: by, onChange: (value) => change({ by: value }), options: groupTypes.filter((t) => tagAvailable || t.value !== 'tag') })] }) : null,
      (!group || by !== 'split') ? jsx(Select, { label: 'Split', value: split, onChange: (value) => change({ split: value }), options: [{ value: 'all', label: 'All splits' }, { value: 'validation', label: 'Validation' }, { value: 'train', label: 'Train' }] }) : null,
      (!group || by !== 'class') ? jsx(Select, { label: 'Execution class', value: executionClass, onChange: (value) => change({ executionClass: value }), options: [{ value: 'all', label: 'All classes' }, { value: 'pooled', label: 'Pooled' }, { value: 'isolated', label: 'Isolated' }, { value: 'multi_node', label: 'Multi-Node' }] }) : null,
      activeFilters ? jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => change({ search: '', split: 'all', executionClass: 'all' }), children: 'Reset filters' }) : null,
    ] }) : null,
    !filtered.length || (view === 'groups' && !groups.length) || (group && !open) || (definition && !selectedDef) ? caseKey ? jsx(Button, { size: 'sm', variant: 'outline', onClick: () => change({ caseKey: '' }), children: '← Back to cases' }) : jsx(EmptyState, { title: 'No matching cases', message: activeFilters ? 'Try another search or reset the filters.' : 'No cases are available in this group.' })
      : view === 'groups' && !group ? jsxs('div', { className: 'bench-stack', children: [
        jsx('div', { className: 'bench-muted', role: 'status', children: `${suiteCount(filtered.length)} · ${caseCount(total)}${by === 'tag' ? ' · A suite can have multiple tags' : ''}` }),
        jsx(CatalogCards, { groups, by, restore: restoreGroup.current, onOpen: (g) => {
          restoreDef.current = ''
          change({ group: g.key, definition: g.definitions.length === 1 ? g.definitions[0].definition_id : '', caseKey: '' })
        } }),
      ] }) : inOverview ? jsx(CatalogCards, {
        groups: groupCatalog(open.definitions, 'definition'), by: 'definition', restore: restoreDef.current,
        onOpen: (g) => change({ definition: g.key, caseKey: '' }),
      }) : jsx(CatalogCases, {
        definitions: shown, scoped: !!selectedDef, browser, change, ctx, nodeDid, profiles: catalog.profiles ?? [],
        launching, onLaunchSuite, onQuickLaunchSingleCase, onAddToLauncher,
      }),
  ] })
}
function LauncherDrawer({ ctx, nodeDid, catalog, draft, setDraft, submitting, beginLaunch, onClose, onLaunched }) {
  const launcher = useRef(null)
  useEffect(() => {
    const source = typeof document === 'undefined' ? null : document.activeElement
    launcher.current?.focus({ preventScroll: true })
    launcher.current?.scrollIntoView({ block: 'start' })
    return () => { if (source?.isConnected) source.focus() }
  }, [])
  const [error, setError] = useState('')

  const definitions = catalog?.definitions ?? []
  const profiles = catalog?.profiles ?? []
  const selectedDef = draft.selectedDefinitionId ? definitions.find((d) => d.definition_id === draft.selectedDefinitionId) : definitions[0]
  const casesForDef = selectedDef?.cases ?? []
  const effectiveCaseId = draft.selectedCaseId && !casesForDef.some((c) => c.case_id === draft.selectedCaseId) ? '' : draft.selectedCaseId || casesForDef[0]?.case_id || ''

  const anySelectedOauth = useMemo(() => {
    const selected = new Set(draft.selectedProfileIds)
    return profiles.some((p) => selected.has(p.profile_id) && p.uses_node_oauth)
  }, [draft.selectedProfileIds, profiles])

  const preview = useMemo(
    () =>
      validateAndBuildLaunch({
        ...draft,
        nodeDid,
        definitions,
        profiles,
        selectedDefinitionId: selectedDef?.definition_id ?? '',
        selectedCaseId: effectiveCaseId,
        batchId: 'preview',
      }),
    [draft, nodeDid, definitions, profiles, selectedDef, effectiveCaseId],
  )

  const selectSingleNodeValidationSuites = () => {
    const ids = definitions
      .filter((d) => !d.host_bash && d.execution_class?.kind !== 'multi_node' && (d.cases ?? []).some((c) => c.split === 'validation'))
      .map((d) => d.definition_id)
    setDraft((prev) => ({ ...prev, mode: 'batch', split: 'validation', selectedSuiteIds: ids }))
  }

  const launch = async () => {
    if (submitting || nodeDid !== resolveDataNodeDid(ctx)) return
    setError('')
    const freshBatchId = `bench-batch-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`
    const built = validateAndBuildLaunch({
      ...draft,
      nodeDid,
      definitions,
      profiles,
      selectedDefinitionId: selectedDef?.definition_id ?? '',
      selectedCaseId: effectiveCaseId,
      batchId: freshBatchId,
    })
    if (!built.ok) { setError(built.error); return }
    if (!hasEvalPort(ctx)) { setError('Eval capability is unavailable on this host.'); return }
    const release = beginLaunch()
    if (!release) return
    try {
      if (built.kind === 'batch') {
        const receipt = await ctx.eval.launchBatch(built.request)
        const optimistic = (receipt?.runs ?? []).map((r, i) => buildOptimisticRunItem(r, built.request.runs[i], definitions, profiles))
        toast.success(`Launched batch ${receipt.batch_id} (${receipt.runs?.length ?? 0} suites)`)
        onLaunched(optimistic)
      } else {
        const receipt = await ctx.eval.launch(built.request)
        toast.success(`Launched run ${receipt.run_id} (${receipt.planned_slots} planned slot(s))`)
        onLaunched([buildOptimisticRunItem(receipt, built.request, definitions, profiles)])
      }
    } catch (err) {
      setError(errorText(err))
    } finally {
      release()
    }
  }

  return jsxs('section', {
    className: 'bench-launcher',
    'aria-label': 'Eval Launcher', ref: launcher, tabIndex: -1, 'aria-busy': submitting,
    children: [
      jsxs('div', {
        className: 'bench-row',
        children: [
          jsxs('div', { children: [jsx('strong', { children: 'Launch Benchmark Run' }), jsx('div', { className: 'bench-muted', children: 'Trials continue on this node after you close the window.' })] }),
          jsx(Button, { size: 'xs', variant: 'ghost', disabled: submitting, onClick: onClose, children: 'Close' }),
        ],
      }),
      error ? jsx('div', { role: 'alert', className: 'bench-banner bench-banner-error', children: error }) : null,
      jsx(FilterButtons, {
        value: draft.mode,
        onChange: (modeVal) => !submitting && setDraft((prev) => ({ ...prev, mode: modeVal, selectedCaseId: modeVal === 'single_case' ? effectiveCaseId : prev.selectedCaseId })),
        options: [['single_case', 'Single Case'], ['selected_cases', 'Selected Cases'], ['full_suite', 'Full Suite'], ['batch', 'Multi-Suite Batch']],
      }),

      jsxs('fieldset', {
        className: 'bench-launcher-grid', disabled: submitting,
        children: [
          jsxs('div', {
            className: 'bench-section',
            children: [
              jsx('div', { className: 'bench-label', children: `1. Inference Profiles (${draft.selectedProfileIds.length} selected)` }),
              profiles.length === 0
                ? jsx('div', { className: 'bench-muted', children: 'No inference profiles configured on this node.' })
                : jsx('div', {
                    className: 'bench-options',
                    children: profiles.map((p) => {
                      const selected = draft.selectedProfileIds.includes(p.profile_id)
                      const unusable = !p.enabled || (p.uses_node_oauth && (p.oauth_accounts_ready ?? 0) < 1)
                      return jsxs('label', {
                        className: `bench-option ${selected ? 'bench-option-selected' : ''} ${unusable ? 'bench-option-disabled' : ''}`,
                        children: [
                          jsxs('div', {
                            className: 'bench-group',
                            children: [
                              jsx('input', { type: 'checkbox', checked: selected, disabled: unusable && !selected, onChange: () => setDraft((prev) => ({ ...prev, selectedProfileIds: toggleInList(prev.selectedProfileIds, p.profile_id) })) }),
                              jsxs('div', { children: [jsx('strong', { children: p.display_name || p.model_name }), jsx('div', { className: 'bench-muted bench-mono', children: `${p.model_name} (${p.profile_id})` })] }),
                            ],
                          }),
                          jsx(ProfileBadges, { profile: p }),
                        ],
                      }, p.profile_id)
                    }),
                  }),
              anySelectedOauth
                ? jsx('div', { className: 'bench-banner bench-banner-warn', children: 'OAuth profile selected: Desktop shell will prompt for native confirmation before launching.' })
                : null,
            ],
          }),

          jsxs('div', {
            className: 'bench-section',
            children: [
              jsxs('div', {
                className: 'bench-row',
                children: [
                  jsx('div', { className: 'bench-label', children: '2. Target Scope' }),
                  draft.mode === 'batch' ? jsx(Button, { size: 'xs', variant: 'outline', onClick: selectSingleNodeValidationSuites, children: 'Select Validation Suites' }) : null,
                ],
              }),
              draft.mode === 'batch'
                ? jsx('div', {
                    className: 'bench-options',
                    children: definitions.map((d) => {
                      const selected = draft.selectedSuiteIds.includes(d.definition_id)
                      return jsxs('label', {
                        className: `bench-option ${selected ? 'bench-option-selected' : ''} ${d.host_bash ? 'bench-option-disabled' : ''}`,
                        children: [
                          jsxs('div', {
                            className: 'bench-group',
                            children: [
                              jsx('input', { type: 'checkbox', checked: selected, disabled: d.host_bash && !selected, onChange: () => setDraft((prev) => ({ ...prev, selectedSuiteIds: toggleInList(prev.selectedSuiteIds, d.definition_id) })) }),
                              jsxs('div', { children: [jsx('strong', { children: d.title || d.definition_id }), jsx('div', { className: 'bench-muted', children: `${d.case_count} cases` })] }),
                            ],
                          }),
                          jsx(ExecBadge, { execClass: d.execution_class }),
                        ],
                      }, d.definition_id)
                    }),
                  })
                : jsxs('div', {
                    className: 'bench-stack',
                    children: [
                      jsx(Select, {
                        label: 'Eval Suite',
                        value: selectedDef?.definition_id || '',
                        onChange: (defId) => {
                          const nextDef = definitions.find((d) => d.definition_id === defId)
                          setDraft((prev) => ({ ...prev, selectedDefinitionId: defId, selectedCaseId: nextDef?.cases?.[0]?.case_id ?? '', selectedCaseIds: [] }))
                        },
                        options: definitions.map((d) => ({ value: d.definition_id, label: `${d.title || d.definition_id} (${d.case_count})${d.host_bash ? ' [CLI only]' : ''}` })),
                      }),
                      draft.mode === 'single_case'
                        ? jsx(Select, { label: 'Case', value: effectiveCaseId, onChange: (cid) => setDraft((prev) => ({ ...prev, selectedCaseId: cid })), options: casesForDef.map((c) => ({ value: c.case_id, label: `${c.case_id} (${c.split})` })) })
                        : null,
                      draft.mode === 'selected_cases'
                        ? jsx('div', {
                            className: 'bench-options',
                            children: casesForDef.map((c) => {
                              const checked = draft.selectedCaseIds.includes(c.case_id)
                              return jsxs('label', {
                                className: `bench-option ${checked ? 'bench-option-selected' : ''}`,
                                children: [
                                  jsxs('div', { className: 'bench-group', children: [jsx('input', { type: 'checkbox', checked, onChange: () => setDraft((prev) => ({ ...prev, selectedCaseIds: toggleInList(prev.selectedCaseIds, c.case_id) })) }), jsx('span', { className: 'bench-mono', children: `${c.case_id} · ${c.split}` })] }),
                                  jsx(ExecBadge, { execClass: c.execution_class }),
                                ],
                              }, c.case_id)
                            }),
                          })
                        : null,
                    ],
                  }),
            ],
          }),

          jsxs('div', {
            className: 'bench-section',
            children: [
              jsx('div', { className: 'bench-label', children: '3. Execution Options' }),
              jsxs('div', {
                className: 'bench-fields',
                children: [
                  jsxs('label', {
                    className: 'bench-field',
                    children: ['Scope', jsx(Select, { label: 'Execution Scope', value: draft.scope, onChange: (v) => setDraft((p) => ({ ...p, scope: v })), options: [{ value: 'auto', label: 'auto' }, { value: 'isolated', label: 'isolated' }, { value: 'pooled', label: 'pooled' }] })],
                  }),
                  draft.mode === 'full_suite' || draft.mode === 'batch'
                    ? jsxs('label', { className: 'bench-field', children: ['Split', jsx(Select, { label: 'Split', value: draft.split, onChange: (v) => setDraft((p) => ({ ...p, split: v })), options: [{ value: 'validation', label: 'validation' }, { value: 'train', label: 'train' }] })] })
                    : null,
                ],
              }),
              jsxs('div', {
                className: 'bench-fields',
                children: [
                  jsxs('label', { className: 'bench-field', children: ['Trials / case', jsx(Input, { type: 'number', value: String(draft.trialsPerCase ?? ''), onChange: (e) => setDraft((p) => ({ ...p, trialsPerCase: e.target.value })) })] }),
                  jsxs('label', { className: 'bench-field', children: ['Concurrency', jsx(Input, { type: 'number', value: String(draft.concurrency ?? ''), onChange: (e) => setDraft((p) => ({ ...p, concurrency: e.target.value })) })] }),
                  jsxs('label', { className: 'bench-field', children: ['Seed base', jsx(Input, { type: 'number', value: String(draft.seedBase ?? ''), onChange: (e) => setDraft((p) => ({ ...p, seedBase: e.target.value })) })] }),
                ],
              }),
              jsx('div', {
                className: 'bench-group',
                style: { marginTop: 4 },
                children: jsx(Button, {
                  size: 'sm',
                  variant: 'brand',
                  disabled: submitting || !preview.ok,
                  onClick: () => void launch(),
                  children: submitting ? 'Launching…' : draft.mode === 'batch' ? `Launch Batch (${draft.selectedSuiteIds.length} suites)` : `Launch (${preview.ok ? preview.plannedSlots : 0} slots)`,
                }),
              }),
              jsx('div', { className: 'bench-muted', role: 'status', children: !preview.ok ? preview.error : `${preview.plannedSlots} planned ${preview.plannedSlots === 1 ? 'trial' : 'trials'} · ${preview.kind === 'batch' ? draft.split : preview.request.split} · ${draft.selectedProfileIds.length} ${draft.selectedProfileIds.length === 1 ? 'profile' : 'profiles'}` }),
            ],
          }),
        ],
      }),
    ],
  })
}

// The run stream carries activity, not a message stream. Use only IDs reported
// for this trial by the eval host, never a run/case ID or text from a message.
export function sessionAddress(detail, row, nodeDid) {
  const candidates = [detail, detail?.trial, detail?.evidence, detail?.transcript, detail?.session, row]
  const id = candidates.find((p) => typeof p?.session_id === 'string' && p.session_id.trim())?.session_id
  const compatible = candidates.filter((p) => p && (!p.session_id || p.session_id === id))
  const node = compatible.find((p) => typeof p.trial_node_did === 'string' && p.trial_node_did.trim())?.trial_node_did || nodeDid
  return id && node ? { session_id: id, node_did: node } : null
}

const asList = (value) => Array.isArray(value) ? value : value == null ? [] : [value]
const bySequence = (messages) => {
  const rows = asList(messages)
  return rows.every((m) => Number.isInteger(m?.sequence)) ? [...rows].sort((a, b) => a.sequence - b.sequence) : rows
}
const displayText = (value) => prettyJson(value, Infinity)
const isPrivatePart = (part) => /reasoning|thinking|signature|redacted|internal/i.test(String(part?.type ?? part?.kind ?? ''))

function messageParts(message) {
  if (typeof message === 'string') return [message]
  if (message?.blocks != null) {
    if (typeof message.blocks !== 'string') return asList(message.blocks)
    try { return asList(JSON.parse(message.blocks)) } catch { return [] }
  }
  if (message?.type || message?.kind) return [message]
  return asList(message?.content ?? message?.text ?? message?.parts ?? message?.output ?? message?.payload)
}

// Match result blocks to the original tool name without moving them out of
// sequence. A user-role message may itself consist entirely of tool results.
export function sessionEvents(messages) {
  const toolNames = new Map()
  const events = []
  for (const message of bySequence(messages)) {
    if (!message || isPrivatePart(message)) continue
    const role = String(message.role ?? 'assistant').toLowerCase()
    if (!['assistant', 'user', 'agent', 'tool', 'model'].includes(role)) continue
    const parts = messageParts(message)
    for (const part of parts) {
      if (part == null || isPrivatePart(part)) continue
      const type = part.type || part.kind || 'text'
      const call = part.call_id ?? part.tool_call_id ?? message.tool_call_id
      const stamp = { sequence: message.sequence, time: message.created_at }
      if (type === 'tool_call' || type === 'tool_use') {
        const name = part.name || part.tool_name || 'Tool'
        if (call) toolNames.set(call, name)
        events.push({ ...stamp, kind: 'tool', title: `Call · ${name}`, id: call, body: displayText(part.arguments ?? part.input ?? {}) })
      } else if (type === 'tool_result' || role === 'tool') {
        const result = asList(part.parts ?? part.content ?? part.result ?? part.output ?? part.text ?? part)
          .filter((p) => !isPrivatePart(p)).map((p) => typeof p === 'string' ? p : p?.text ?? (p?.type ? `[${p.type}]` : displayText(p))).join('\n')
        const name = toolNames.get(call) || part.name || message.name
        events.push({ ...stamp, kind: 'tool', title: `${part.is_error ? 'Tool error' : 'Result'}${name ? ` · ${name}` : ''}`, id: call, body: result || 'No text output recorded.' })
      } else {
        const body = typeof part === 'string' ? part : part.text ?? part.content ?? part.output ?? part.value
        if (body == null && type === 'text') continue
        events.push({ ...stamp, kind: role === 'user' ? 'user' : 'assistant', title: role === 'user' ? 'User' : 'Assistant', body: body == null ? `[${type}]` : displayText(body) })
      }
    }
  }
  return events
}

export function retainedSession(detail) {
  const transcript = detail?.transcript
  const messages = Array.isArray(transcript) ? transcript : transcript?.messages ?? detail?.messages ?? detail?.session?.messages
  const events = sessionEvents(messages)
  const requests = []
  for (const [index, stage] of asList(transcript?.stages).entries()) {
    if (!stage) continue
    const stats = [stage.lifecycle_state, stage.model_turns != null ? `${stage.model_turns} turns` : null,
      stage.tool_calls?.total != null ? `${stage.tool_calls.total} tools` : null,
      stage.usage ? formatTokens(stage.usage.input_tokens, stage.usage.output_tokens) : null].filter(Boolean).join(' · ')
    requests.push({ kind: 'request', title: [`Request ${index + 1}`, stage.stage_id].filter(Boolean).join(' · '), body: stats, id: stage.request_id, time: stage.created_at })
    const turns = sessionEvents(stage.messages ?? stage.turns)
    const prompt = stage.prompt ?? stage.input?.text ?? (typeof stage.input === 'string' ? stage.input : null)
    if (prompt && !turns.some((e) => e.kind === 'user')) requests.push({ kind: 'user', title: 'Prompt', body: displayText(prompt) })
    requests.push(...turns)
    const outputs = sessionEvents(stage.outputs)
    if (!turns.length) requests.push(...outputs)
    if (!turns.length && !outputs.length && asList(stage.outputs).length) {
      requests.push({ kind: 'request', title: 'Recorded output', body: 'No displayable text in this output.' })
    }
    if (stage.final_output != null && !isPrivatePart(stage.final_output)) {
      const final = displayText(stage.final_output?.text ?? stage.final_output)
      if (final && requests[requests.length - 1]?.body !== final) requests.push({ kind: 'assistant', title: 'Final output', body: final })
    }
  }
  return { events, requests }
}

function SessionEntry({ event, searching }) {
  const [open, setOpen] = useState(false)
  const isTool = event.kind === 'tool'
  const expanded = !isTool || open || searching
  return jsxs('li', { className: `bench-event bench-event-${event.kind}`, children: [
    jsxs('div', { className: 'bench-row', children: [
      jsxs('div', { className: 'bench-group', children: [
        isTool && !searching ? jsx('button', { type: 'button', className: 'bench-tool-toggle', 'aria-expanded': open, onClick: () => setOpen((prev) => !prev), children: `${open ? '▾' : '▸'} ${event.title}` }) : jsx('strong', { children: event.title }),
        event.id ? jsx('span', { className: 'bench-muted bench-mono', children: String(event.id) }) : null,
      ] }),
      jsx('span', { className: 'bench-muted', children: [event.sequence != null ? `#${event.sequence}` : null, event.time ? formatTimestamp(event.time) : null].filter(Boolean).join(' · ') }),
    ] }),
    expanded && event.body ? jsx(isTool ? 'pre' : 'div', { className: isTool ? 'bench-code bench-tool-payload' : 'bench-message', children: event.body }) : null,
  ] })
}

function TranscriptReader({ events, source, live }) {
  const [search, setSearch] = useState('')
  const [follow, setFollow] = useState(false)
  const frame = useRef(null)
  const needle = search.trim().toLowerCase()
  const visible = useMemo(() => events.map((event, index) => ({ event, index })).filter(({ event }) =>
    !needle || [event.title, event.body, event.id].some((v) => String(v ?? '').toLowerCase().includes(needle))), [events, needle])
  const jump = (end) => {
    const node = frame.current
    if (node) node.scrollTop = end ? node.scrollHeight : 0
  }
  useEffect(() => { if (follow && !needle) jump(true) }, [follow, visible, needle])
  useEffect(() => { if (!follow) jump(false) }, [needle, source])
  return jsxs('div', { className: 'bench-stack', children: [
    jsxs('div', { className: 'bench-row', children: [
      jsx('strong', { children: `${source} · ${visible.length}${needle ? ` / ${events.length}` : ''} ${events.length === 1 ? 'entry' : 'entries'}` }),
      jsxs('div', { className: 'bench-group', children: [
        jsx(Button, { size: 'xs', variant: 'ghost', onClick: () => { setFollow(false); jump(false) }, children: 'Start' }),
        jsx(Button, { size: 'xs', variant: 'ghost', onClick: () => jump(true), children: 'Latest' }),
        live ? jsxs('label', { className: 'bench-group', children: [jsx('input', { type: 'checkbox', checked: follow, disabled: Boolean(needle), onChange: (e) => setFollow(e.target.checked) }), 'Follow live'] }) : null,
      ] }),
    ] }),
    jsxs('label', { className: 'bench-field', children: ['Search session', jsx(Input, { value: search, onChange: (e) => { setSearch(e.target.value); setFollow(false) }, placeholder: 'Find text, tools, or call IDs…' })] }),
    visible.length ? jsx('ol', { className: 'bench-transcript', 'aria-label': source, tabIndex: 0, ref: frame,
      onScroll: (e) => {
        const node = e.currentTarget
        if (follow && node.scrollHeight - node.clientHeight - node.scrollTop > 32) setFollow(false)
      },
      children: visible.map(({ event, index }) => jsx(SessionEntry, { event, searching: Boolean(needle) }, `${source}:${event.sequence ?? ''}:${index}:${event.kind}`)),
    }) : jsx('span', { className: 'bench-muted', children: 'No entries match this search.' }),
  ] })
}

function TrialSession({ ctx, detail, row, live, load, loading, checks }) {
  const [tab, setTab] = useState('session')
  const address = useMemo(() => sessionAddress(detail, row, resolveDataNodeDid(ctx)), [ctx, detail, row])
  const q = useBenchQuery(ctx, 'bench-trial-messages', 'list_bench_trial_messages', {
    enabled: Boolean(address), args: address || {}, intervalMs: live ? 5000 : 0,
  })
  const wasLive = useRef(live)
  useEffect(() => {
    if (wasLive.current && !live && address) q.refresh()
    wasLive.current = live
  }, [live, address?.session_id, q.refresh])
  const stored = useMemo(() => {
    if (!address) return []
    return sessionEvents((q.data?.results ?? []).filter((m) => m.session_id === address.session_id && m.node_did === address.node_did))
  }, [q.data, address?.session_id, address?.node_did])
  const retained = useMemo(() => retainedSession(detail), [detail])
  const messages = stored.length ? stored : retained.events
  const requestOnly = messages.length === 0
  const requestsVisible = tab === 'requests' && retained.requests.length > 0
  const events = requestsVisible || requestOnly ? retained.requests : messages
  const source = requestsVisible || requestOnly ? 'Retained requests' : stored.length ? 'Session messages' : 'Retained messages'
  const checking = address && q.loading && !q.data
  const buttons = [['session', 'Session']]
  if (retained.requests.length && !requestOnly) buttons.push(['requests', 'Requests'])
  buttons.push(['checks', `Checks (${detail?.verdicts?.length ?? 0})`])
  return jsxs('div', { className: 'bench-stack', children: [
    jsxs('div', { className: 'bench-row', children: [
      jsx(FilterButtons, { value: requestsVisible && !requestOnly ? 'requests' : tab === 'checks' ? tab : 'session', options: buttons, onChange: setTab }),
      jsxs('div', { className: 'bench-group', children: [
        address ? jsx(LastUpdated, { at: q.updatedAt, loading: q.loading }) : null,
        jsx(Button, { size: 'xs', variant: 'outline', disabled: loading || Boolean(checking), onClick: () => { void load(); if (address) q.refresh() }, children: 'Refresh trial' }),
      ] }),
    ] }),
    address ? jsx('div', { className: 'bench-muted bench-mono', children: `Session · ${address.session_id}${live ? ' · Checking every 5s' : ''}` }) : null,
    tab === 'checks' ? checks : jsxs('div', { className: 'bench-stack', children: [
      address && q.error ? jsx(ErrorState, { title: 'Could not refresh session messages', message: errorText(q.error), onRetry: q.refresh }) : null,
      checking ? jsx(LoadingState, { label: 'Looking up session messages…' }) : null,
      address && (q.data?.next_offset != null || q.data?.truncated) ? jsx('div', { className: 'bench-banner bench-banner-warn', children: 'Only part of this session was returned by the node.' }) : null,
      requestOnly && events.length && !checking ? jsx('div', { className: 'bench-banner', children: `Only retained requests are available. Intermediate messages and tool results may be missing.${detail?.transcript_unavailable_reason ? ` ${errorText(detail.transcript_unavailable_reason)}` : ''}` }) : null,
      events.length ? jsx(TranscriptReader, { events, source, live }, source) : !checking && !loading ? jsx(EmptyState, {
        title: live ? 'Waiting for session data' : 'No session messages available',
        message: detail?.transcript_unavailable_reason ? errorText(detail.transcript_unavailable_reason) : (live ? 'This view checks for new messages while the trial runs.' : 'This node has no visible messages or retained transcript for the trial. You can still review its checks.'),
      }) : null,
    ] }),
  ] })
}

function InlineTrialInspector({ ctx, nodeDid, target, onClose, row, index, total, moveTrial }) {
  const [detail, setDetail] = useState(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(true)
  const revision = useRef(0)
  const inFlight = useRef(false)
  const { runId, trialId } = target
  const liveRow = row?.active ? row : null
  const live = Boolean(liveRow)
  const load = useCallback(async () => {
    if (inFlight.current || nodeDid !== resolveDataNodeDid(ctx)) return
    const mine = ++revision.current
    inFlight.current = true
    setLoading(true)
    try {
      const result = await ctx.eval.trialDetail(runId, trialId)
      if (mine !== revision.current || nodeDid !== resolveDataNodeDid(ctx)) return
      if (!result || (result.trial_id && result.trial_id !== trialId) || (result.run_id && result.run_id !== runId) ||
          (result.case_id && target.caseId && result.case_id !== target.caseId) || (result.cell_id && target.cellId && result.cell_id !== target.cellId)) throw new Error('No matching trial detail was returned.')
      setDetail(result)
      setError('')
    } catch (err) {
      if (mine === revision.current) setError(errorText(err))
    } finally {
      if (mine === revision.current) { inFlight.current = false; setLoading(false) }
    }
  }, [ctx, nodeDid, runId, trialId, target.caseId, target.cellId])

  useEffect(() => {
    // Also fetch once on transition to completed, superseding any live request.
    void load()
    const timer = live ? setInterval(load, 5000) : null
    return () => {
      revision.current += 1
      inFlight.current = false
      if (timer != null) clearInterval(timer)
    }
  }, [load, live])

  const orderedVerdicts = useMemo(() => {
    const rank = (cls) => (cls === 'fail' ? 0 : cls === 'not_evidence' ? 1 : cls === 'unknown' ? 2 : 3)
    return (detail?.verdicts ?? [])
      .map((v) => ({ ...v, evidenceClass: classifyVerdictOutcome(v.kind, v.provider_reason) }))
      .sort((a, b) => rank(a.evidenceClass) - rank(b.evidenceClass) || String(a.stage_id ?? '').localeCompare(String(b.stage_id ?? '')))
  }, [detail])
  const badge = slotClassBadge(live ? 'running' : detail?.outcome_kind || row?.status)
  return jsxs('section', { className: 'bench-inspector', 'aria-label': 'Trial session', children: [
    jsxs('div', { className: 'bench-row', children: [
      jsxs('div', { className: 'bench-group', children: [
        jsx('h2', { className: 'bench-detail-title', children: target.caseId || trialId }),
        badge.label !== 'unknown' ? jsx(Badge, { variant: badge.variant, children: badge.label }) : null,
        typeof detail?.score_bp === 'number' ? jsx(Badge, { variant: 'outline', children: formatPassRate(detail.score_bp) }) : null,
      ] }),
      jsxs('div', { className: 'bench-group', children: [
        index >= 0 && total > 1 ? jsxs('div', { className: 'bench-group', children: [
          jsx(Button, { size: 'sm', variant: 'ghost', disabled: index === 0, onClick: () => moveTrial(-1), children: '← Previous' }),
          jsx('span', { className: 'bench-muted', children: `${index + 1} of ${total}` }),
          jsx(Button, { size: 'sm', variant: 'ghost', disabled: index + 1 >= total, onClick: () => moveTrial(1), children: 'Next →' }),
        ] }) : null,
        jsx(Button, { size: 'sm', variant: 'outline', onClick: onClose, children: 'Back to trials' }),
      ] }),
    ] }),
    jsx('div', { className: 'bench-muted bench-mono', children: [row?.cell_label || target.cellId, `Trial ${trialId}`, detail?.attempt != null ? `Attempt ${detail.attempt}` : null].filter(Boolean).join(' · ') }),
    liveRow ? jsxs('div', { className: 'bench-banner', children: [
      jsxs('div', { className: 'bench-group', children: [jsx('span', { className: 'bench-dot-live', 'aria-hidden': true }), jsx('strong', { children: liveRow.stage_id ? `In progress · ${liveRow.stage_id}` : 'In progress' })] }),
      jsx('span', { className: 'bench-muted', children: [formatTokens(liveRow.input_tokens, liveRow.output_tokens), formatDurationSecs(liveRow.elapsed_secs), liveRow.model_turns == null ? null : `${liveRow.model_turns} turns`, liveRow.tool_calls == null ? null : `${liveRow.tool_calls} tools`, liveRow.last_tool].filter(Boolean).join(' · ') }),
    ] }) : null,
    loading && !detail && !error ? jsx(LoadingState, { label: 'Loading trial detail…' }) : null,
    error ? jsx(ErrorState, { title: 'Could not refresh trial detail', message: error, onRetry: () => void load() }) : null,
    jsx(TrialSession, { ctx, detail, row: row || target, live, load, loading, checks: detail ? jsx(TrialChecks, { detail, orderedVerdicts }) : jsx('div', { className: 'bench-muted', children: 'No checks available yet.' }) }),
  ] })
}

function TrialChecks({ detail, orderedVerdicts }) {
  return jsxs('div', { className: 'bench-stack bench-trial-checks', children: [
              jsxs(Grid, {
                minWidth: 160,
                children: [
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Trial / Attempt' }), jsx('span', { className: 'bench-mono', children: `#${detail.trial_index} · attempt ${detail.attempt}` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Verdicts' }), jsx('span', { children: `${orderedVerdicts.filter((v) => v.evidenceClass === 'pass').length} pass · ${orderedVerdicts.filter((v) => v.evidenceClass === 'fail').length} fail · ${orderedVerdicts.filter((v) => v.evidenceClass === 'not_evidence').length} not evidence` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Tokens' }), jsx(Fact, { children: formatTokens(detail.transcript?.usage?.input_tokens ?? detail.evidence?.live?.input_tokens, detail.transcript?.usage?.output_tokens ?? detail.evidence?.live?.output_tokens) })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Elapsed / Tools' }), jsx('span', { children: `${formatDurationSecs(detail.evidence?.live?.elapsed_secs)} · ${detail.evidence?.live?.tool_calls ?? '—'} tools` })] }),
                ],
              }),
              detail.trial_home
                ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Trial Home (on node)' }), jsx('span', { className: 'bench-mono', children: detail.trial_home })] })
                : null,
              jsxs('div', {
                children: [
                  jsx('div', { className: 'bench-label', style: { marginBottom: 6 }, children: `Verdicts & Unmet Checks (${orderedVerdicts.length})` }),
                  orderedVerdicts.length === 0
                    ? jsx('div', { className: 'bench-muted', children: 'No verdicts recorded yet.' })
                    : jsx('div', {
                        className: 'bench-stack',
                        children: orderedVerdicts.map((v, vIdx) =>
                          jsxs('div', {
                            className: `bench-check ${v.evidenceClass === 'fail' ? 'bench-check-fail' : v.evidenceClass === 'pass' ? 'bench-check-pass' : ''}`,
                            children: [
                              jsxs('div', {
                                className: 'bench-row',
                                children: [
                                  jsxs('div', { className: 'bench-group', children: [jsx(Badge, { variant: slotClassBadge(v.evidenceClass).variant, children: v.kind }), jsx('strong', { className: 'bench-mono', children: `${v.stage_id} · ${v.check}` })] }),
                                  jsxs('div', {
                                    className: 'bench-group',
                                    children: [
                                      jsx(Badge, { variant: 'outline', children: v.tier }),
                                      typeof v.score_bp === 'number' ? jsx(Badge, { variant: 'outline', children: formatPassRate(v.score_bp) }) : null,
                                      v.provider_reason ? jsx(Badge, { variant: 'yellow', children: v.provider_reason }) : null,
                                    ],
                                  }),
                                ],
                              }),
                              v.detail ? jsx('div', { className: 'bench-muted', children: v.detail }) : null,
                            ],
                          }, v.verdict_id || `${v.stage_id || 'stage'}-${v.check || 'check'}-${vIdx}`),
                        ),
                      }),
                ],
              }),
  ] })
}

export function isLiveRun(run) {
  return run?.active === true || run?.status === 'running'
}

function runProfileLabels(run, profileNames) {
  return [...new Set((run.cells ?? []).map((c) => profileNames?.get(c.inference_profile_id) || c.model_name || c.label || c.inference_profile_id).filter(Boolean))]
}

export function getRunProgress(slots = {}) {
  const recorded = (slots.passed ?? 0) + (slots.failed ?? 0) + (slots.not_evidence ?? 0)
  return { planned: Math.max(slots.planned ?? 0, recorded), recorded }
}

export function browseRuns(runs, { query = '', status = 'all', filter, defTags, profileNames } = {}) {
  const terms = query.toLowerCase().trim().split(/\s+/).filter(Boolean)
  const ids = filter?.runIds?.length ? new Set(filter.runIds) : null
  const result = { live: [], history: [] }
  const ordered = [...runs].sort((a, b) => String(b.created_at ?? '').localeCompare(String(a.created_at ?? '')) || a.run_id.localeCompare(b.run_id))
  for (const run of ordered) {
    const live = isLiveRun(run)
    if (ids ? !ids.has(run.run_id) : filter?.suiteCategory && normalizeSuiteCategory(run.definition_id, defTags?.get(run.definition_id)) !== filter.suiteCategory) continue
    if (terms.length > 0) {
      const haystack = [shortSuiteTitle(run.definition_title, run.definition_id), run.definition_title, run.definition_id, run.run_id, run.split, run.status,
        ...runProfileLabels(run, profileNames), ...(run.cells ?? []).flatMap((c) => [c.label, c.model_name, c.inference_profile_id])].filter(Boolean).join(' ').toLowerCase()
      if (!terms.every((word) => haystack.includes(word))) continue
    }
    if (live) result.live.push(run)
    else if (status === 'all' || (status === 'other' ? !['completed', 'failed', 'cancelled'].includes(run.status) : run.status === status)) result.history.push(run)
  }
  return result
}

function RunProgress({ slots }) {
  const { planned, recorded } = getRunProgress(slots)
  if (!planned) return jsx('span', { className: 'bench-muted', children: 'No trial count yet' })
  return jsxs('span', {
    className: 'bench-run-progress',
    children: [
      jsx('progress', { 'aria-label': 'Trial outcomes recorded', value: recorded, max: planned }),
      jsx('span', { className: 'bench-muted', children: `${recorded} / ${planned} outcomes recorded` }),
    ],
  })
}

// The full title, all models and the run ID stay searchable and appear in detail.
export function shortSuiteTitle(title, definitionId) {
  const text = String(title ?? '').trim()
  const known = BENCH_SUITES.find((s) => s.id === normalizeSuiteSlug(definitionId))
  if (known) return known.label
  if (!text) return definitionId || 'Untitled suite'
  const [name] = text.split(/:\s+|\s+[—–]\s+/)
  return name.length >= 5 && text.length > 55 ? name : text
}

function compactRunTime(iso) {
  const date = new Date(iso)
  if (!iso || !Number.isFinite(date.getTime())) return '—'
  const year = date.getUTCFullYear() === new Date().getUTCFullYear() ? '' : ` ${date.getUTCFullYear()}`
  return `${date.toLocaleString('en-US', { month: 'short', timeZone: 'UTC' })} ${date.getUTCDate()}${year} · ${date.toISOString().slice(11, 16)}`
}

export function runPassed(slots) {
  const { passed, failed, scored } = slots ?? {}
  const total = scored ?? (Number.isInteger(failed) ? passed + failed : null)
  return Number.isInteger(passed) && total > 0 && passed <= total ? `${passed} / ${total}` : '—'
}

function RunRow({ run, live, columns, profileNames, onSelectRun, restore }) {
  const badge = runStatusBadge(run.status)
  const title = run.definition_title || run.definition_id || 'Untitled suite'
  const models = runProfileLabels(run, profileNames)
  const { planned, recorded } = getRunProgress(run.slots)
  const time = formatTimestamp(run.created_at)
  const passed = runPassed(run.slots)
  const metric = live ? planned ? `${recorded} of ${planned} outcomes recorded` : 'No trial count yet' : `Passed / scored: ${passed}`
  return jsxs('tr', { role: 'row', children: [
    jsx('td', { role: 'cell', className: 'bench-col-suite', children: jsx('button', {
      type: 'button', className: 'bench-run-link', ref: restore,
      onClick: () => onSelectRun(run.run_id),
      'aria-label': [title, ...models, run.split, badge.label, metric, time].filter(Boolean).join(', '),
      title: [title, ...models, run.split, time].filter(Boolean).join(' · '),
      children: jsx('span', { className: 'bench-run-name', children: shortSuiteTitle(title, run.definition_id) }),
    }) }),
    columns.model ? jsx('td', { role: 'cell', className: 'bench-col-model', children: jsxs('div', { className: 'bench-model-summary', children: [
      jsx('span', { className: 'bench-run-name', children: models[0] || '—' }),
      models.length > 1 ? jsx('span', { className: 'bench-model-count', children: `+${models.length - 1}` }) : null,
    ] }) }) : null,
    columns.split ? jsx('td', { role: 'cell', className: 'bench-col-split', children: run.split || '—' }) : null,
    jsx('td', { role: 'cell', className: 'bench-col-metric', children: live ? planned ? jsxs('div', { className: 'bench-progress-inline', children: [
      jsx('progress', { 'aria-label': 'Trial outcomes recorded', value: recorded, max: planned }),
      jsx('span', { children: `${recorded} / ${planned}` }),
    ] }) : '—' : jsxs('span', { children: [jsx('span', { className: 'bench-run-caption', children: 'Passed / scored ' }), passed] }) }),
    !live && columns.mean ? jsxs('td', { role: 'cell', className: 'bench-col-mean', children: [jsx('span', { className: 'bench-run-caption', children: 'Mean ' }), formatPassRate(run.headline_bp)] }) : null,
    !live ? jsx('td', { role: 'cell', className: 'bench-col-status', children: jsx(Badge, { variant: badge.variant, children: badge.label }) }) : null,
    columns.time ? jsx('td', { role: 'cell', className: 'bench-col-time', children: jsxs('span', { children: [compactRunTime(run.created_at), jsx('span', { className: 'bench-run-caption', children: ' UTC' })] }) }) : null,
    jsx('td', { className: 'bench-run-arrow', 'aria-hidden': true, children: '›' }),
  ] })
}

function RunList({ rows, title, live, onSelectRun, profileNames, empty, restoreRunId, columns }) {
  const restore = useRef(null)
  useEffect(() => { restore.current?.focus() }, [])
  const headers = [ ['suite', 'Suite'], columns.model && ['model', 'Model'], columns.split && ['split', 'Split'],
    ['metric', live ? 'Trial progress' : 'Passed / scored'], !live && columns.mean && ['mean', 'Mean score'],
    !live && ['status', 'Status'], columns.time && ['time', 'Started (UTC)'] ].filter(Boolean)
  return jsxs('section', {
    className: `bench-run-section${live ? ' bench-run-section-live' : ''}`,
    'aria-label': title,
    children: [
      jsxs('div', {
        className: 'bench-run-section-heading',
        children: [
          jsxs('div', { className: 'bench-group', children: [live && rows.length ? jsx('span', { className: 'bench-dot-live', 'aria-hidden': true }) : null, jsx('h2', { children: title }), jsx(Badge, { variant: live && rows.length ? 'brand' : 'secondary', children: rows.length })] }),
          jsx('span', { className: 'bench-muted', children: live ? 'Refreshes every 5s' : 'Newest first' }),
        ],
      }),
      rows.length === 0 ? jsx('div', { className: 'bench-run-empty', children: empty }) : jsx('div', {
        className: 'bench-run-list',
        children: jsxs('table', { className: 'bench-run-table', role: 'table', 'aria-label': title, children: [
          jsx('thead', { role: 'rowgroup', children: jsxs('tr', { role: 'row', children: [
            headers.map(([id, name]) => jsx('th', { scope: 'col', className: `bench-col-${id}`, children: name }, id)),
            jsx('th', { className: 'bench-run-arrow', 'aria-hidden': true }),
          ] }) }),
          jsx('tbody', { role: 'rowgroup', children: rows.map((run) => jsx(RunRow, {
            run, live, columns, profileNames, onSelectRun, restore: restoreRunId === run.run_id ? restore : undefined,
          }, run.run_id)) }),
        ] }),
      }),
    ],
  })
}

function RunBrowser({ columns, onColumns, runs, restoreRunId, query, onQuery, status, onStatus, runFilter, onClearRunFilter, onSelectRun, definitions, profileNames, loading, error, onRetry, onNewRun }) {
  const [editing, setEditing] = useState(false)
  const defTags = useMemo(() => new Map(definitions.map((d) => [d.definition_id, d.tags ?? []])), [definitions])
  const { live, history } = useMemo(() => browseRuns(runs, { query, status, filter: runFilter, defTags, profileNames }), [runs, query, status, runFilter, defTags, profileNames])
  if (loading && !runs.length) return jsx(LoadingState, { label: 'Loading eval runs…' })
  if (error && !runs.length) return jsx(ErrorState, { title: 'Could not load eval runs', message: error, onRetry })
  if (!runs.length) return jsx(EmptyState, {
    title: 'No eval runs yet', message: 'Start a run to follow live trial activity here. Finished runs will appear in history.',
    action: jsx(Button, { size: 'sm', variant: 'brand', onClick: onNewRun, children: 'New Run' }),
  })
  return jsxs('div', {
    className: 'bench-stack',
    children: [
      error ? jsx(ErrorState, { title: 'Run list could not refresh', message: error, onRetry }) : null,
      jsxs('div', { className: 'bench-run-controls', children: [
        jsxs('label', { className: 'bench-field', children: ['Search runs', jsx(Input, { value: query, onChange: (e) => onQuery(e.target.value), placeholder: 'Suite, model, run ID…' })] }),
        jsx(Select, { label: 'History status', value: status, onChange: onStatus, options: [
          { value: 'all', label: 'All statuses' }, { value: 'completed', label: 'Completed' }, { value: 'failed', label: 'Failed' }, { value: 'cancelled', label: 'Cancelled' }, { value: 'other', label: 'Other' },
        ] }),
        jsx(Button, { size: 'sm', variant: 'outline', 'aria-expanded': editing, onClick: () => setEditing(!editing), children: 'Columns' }),
        query || status !== 'all' ? jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => { onQuery(''); onStatus('all') }, children: 'Reset filters' }) : null,
      ] }),
      editing ? jsx('div', { className: 'bench-column-options', role: 'group', 'aria-label': 'Run columns', children:
        [['model', 'Model'], ['split', 'Split'], ['mean', 'Mean score (history)'], ['time', 'Started']].map(([key, label]) => jsxs('label', {
          children: [jsx('input', { type: 'checkbox', checked: columns[key], onChange: () => onColumns((old) => ({ ...old, [key]: !old[key] })) }), label],
        }, key)) }) : null,
      runFilter ? jsxs('div', { className: 'bench-banner', children: [jsx('span', { children: `Showing runs for ${[runFilter.modelLabel, runFilter.suiteLabel].filter(Boolean).join(' / ') || 'selected comparison'}` }), jsx(Button, { size: 'xs', variant: 'outline', onClick: onClearRunFilter, children: 'Show all runs' })] }) : null,
      jsx(RunList, { columns, restoreRunId, rows: live, title: 'Live now', live: true, onSelectRun, profileNames, empty: query || runFilter ? 'No live runs match this search.' : 'Nothing running right now.' }),
      jsx(RunList, { columns, restoreRunId, rows: history, title: 'Run history', onSelectRun, profileNames, empty: query || status !== 'all' || runFilter ? 'No past runs match these filters.' : 'Runs will appear here when they finish.' }),
    ],
  })
}

function useRunDetail(ctx, run, onRunsChanged) {
  const [detail, setDetail] = useState(null)
  const [stream, setStream] = useState({ status: 'loading', note: '' })
  const [loadError, setLoadError] = useState('')
  const [updatedAt, setUpdatedAt] = useState(null)
  const [retry, setRetry] = useState(0)
  const runId = run.run_id
  const live = isLiveRun(run)
  const changedRef = useRef(onRunsChanged)
  changedRef.current = onRunsChanged

  useEffect(() => {
    const node = resolveDataNodeDid(ctx)
    const inScope = (snap) => snap?.run_id === runId && (!snap.node_did || snap.node_did === node) && resolveDataNodeDid(ctx) === node
    let disposed = false
    let request = 0
    let streamRevision = 0
    let streamStatus = live ? 'connecting' : 'loading'
    let pending = false
    let terminal = false
    let stop = () => {}
    let lastStreamEvent = Date.now()
    const status = (name, note = '') => {
      streamStatus = name
      if (!disposed) setStream({ status: name, note })
    }
    const accept = (snap) => {
      if (disposed || !inScope(snap)) return
      setDetail(snap)
      setUpdatedAt(new Date())
      setLoadError('')
    }
    const load = async (final = false) => {
      if (disposed || (pending && !final)) return
      const mine = ++request
      const revision = streamRevision
      pending = true
      try {
        const snap = await ctx.eval.runDetail(runId)
        if (disposed || mine !== request || revision !== streamRevision) return
        if (!inScope(snap)) throw new Error('No matching run detail was returned.')
        accept(snap)
        if (!live) status('saved')
        else if (snap.active === false && !isLiveRun(snap) && !terminal) {
          terminal = true
          stop()
          status('completed')
          void changedRef.current?.()
        }
      } catch (err) {
        if (disposed || mine !== request || revision !== streamRevision) return
        setLoadError(errorText(err))
        if (!live) status('unavailable')
      } finally {
        if (mine === request) pending = false
      }
    }

    status(streamStatus)
    setLoadError('')
    void load()
    if (!live) return () => { disposed = true }

    if (typeof ctx.eval.streamRun !== 'function') status('polling')
    else stop = subscribeRunStream(ctx.eval, runId, {
      onSnapshot: (snap) => {
        if (!inScope(snap) || terminal) return false
        streamRevision += 1
        lastStreamEvent = Date.now()
        accept(snap)
      },
      onStatus: (name, note) => { if (!terminal) status(name, note) },
      onTerminal: () => {
        if (terminal) return
        terminal = true
        void load(true) // A complete event can arrive before the final snapshot.
        void changedRef.current?.()
      },
      onFallbackLoad: () => void load(),
    })
    // A desktop stream can go quiet without delivering an explicit error.
    // Keep it open, but verify progress via runDetail until events resume.
    const interval = setInterval(() => {
      if (terminal) return
      if ((streamStatus === 'live' || streamStatus === 'connecting') && Date.now() - lastStreamEvent >= 15000) status('quiet')
      if (streamStatus !== 'live') void load()
    }, 5000)
    return () => { disposed = true; clearInterval(interval); stop() }
  }, [ctx, runId, live, retry])

  return { detail, stream, loadError, updatedAt, retryDetail: () => setRetry((n) => n + 1) }
}

const STREAM_LABEL = {
  loading: 'Loading details', connecting: 'Connecting to live updates', live: 'Streaming live',
  reconnecting: 'Reconnecting · checking snapshots', error: 'Live stream unavailable · checking snapshots every 5s',
  quiet: 'No recent stream events · checking snapshots every 5s', polling: 'Checking snapshots every 5s',
  completed: 'Run ended', saved: 'Saved results', unavailable: 'Details unavailable',
}

function RunDetailView({ ctx, nodeDid, selectedRun, profileNames, definition, onBack, onViewSuite, onRunsChanged, onPinBaseline, pinningBaseline }) {
  const { detail: currentDetail, stream, loadError, updatedAt, retryDetail } = useRunDetail(ctx, selectedRun, onRunsChanged)
  const [slotFilter, setSlotFilter] = useState('all')
  const [trialSearch, setTrialSearch] = useState('')
  const [cancelling, setCancelling] = useState(false)
  const [confirmCancel, setConfirmCancel] = useState(false)
  const [inlineTarget, setInlineTarget] = useState(null)
  const titleRef = useRef(null)
  const inspectorRef = useRef(null)
  const trialTrigger = useRef(null)
  const runTitle = selectedRun.definition_title || selectedRun.definition_id || selectedRun.run_id
  useEffect(() => { titleRef.current?.focus() }, [])
  useEffect(() => {
    if (inlineTarget) {
      inspectorRef.current?.focus()
      inspectorRef.current?.scrollIntoView?.({ block: 'start' })
    } else if (trialTrigger.current) {
      const trigger = trialTrigger.current
      trialTrigger.current = null
      ;(trigger.isConnected ? trigger : titleRef.current)?.focus()
    }
  }, [inlineTarget])
  const merged = useMemo(() => mergeRunSlots(currentDetail, selectedRun), [currentDetail, selectedRun])
  const visibleRows = useMemo(() => {
    const query = trialSearch.toLowerCase().trim()
    return filterTrialRows(merged.rows, slotFilter).filter((r) => !query || [r.case_id, r.cell_label, r.stage_id, r.trial_id].filter(Boolean).join(' ').toLowerCase().includes(query))
  }, [merged.rows, slotFilter, trialSearch])
  const order = useOrderedRows(visibleRows)
  const inspectedTrial = inlineTarget ? merged.rows.find((r) => r.trial_id === inlineTarget.trialId) : null
  const active = isLiveRun(selectedRun) && (currentDetail?.active ?? true) && stream.status !== 'completed'
  const badge = runStatusBadge(!isLiveRun(selectedRun) ? selectedRun.status : currentDetail?.status ?? selectedRun.status)
  const displayHeadlineBp = liveReportHeadlineBp(currentDetail) ?? selectedRun.headline_bp ?? null
  const pinPreview = useMemo(() => buildBaselineFromRun(selectedRun, currentDetail, definition?.tags), [selectedRun, currentDetail, definition])
  const modelLabels = runProfileLabels(selectedRun, profileNames)
  const trialContext = (row) => [row.elapsed_secs != null ? formatDurationSecs(row.elapsed_secs) : null, row.model_turns != null ? `${row.model_turns} turns` : null, row.tool_calls != null ? `${row.tool_calls} tools` : null, row.last_tool || null].filter(Boolean).join(' · ')

  const cancelRun = async () => {
    if (!active || cancelling || !confirmCancel || nodeDid !== resolveDataNodeDid(ctx)) return
    setCancelling(true)
    try {
      const receipt = await ctx.eval.cancel(selectedRun.run_id)
      toast.info(receipt?.cancelled ? 'Cancellation requested' : 'This run was already stopped')
      if (nodeDid === resolveDataNodeDid(ctx)) void onRunsChanged?.()
    } catch (err) {
      toast.error(errorText(err))
    } finally {
      setCancelling(false)
      setConfirmCancel(false)
    }
  }
  const trialTarget = (row) => ({ runId: selectedRun.run_id, trialId: row.trial_id, caseId: row.case_id, definitionId: selectedRun.definition_id, cellId: row.cell_id })
  const watchTrial = async (row, trigger) => {
    trialTrigger.current = trigger
    const out = await openTrialTabWithFallback(ctx, trialTarget(row), setInlineTarget)
    if (out.via !== 'tab' && out.error) toast.info(`Opened inline inspector (${out.error})`)
  }
  const openActiveTabs = async (trigger) => {
    trialTrigger.current = trigger
    const rows = merged.rows.filter((r) => r.trial_id)
    const inflight = rows.filter((r) => r.active)
    const chosen = (inflight.length ? inflight : rows).slice(0, 8)
    const out = await openActiveTrialTabsWithFallback(ctx, chosen.map(trialTarget), setInlineTarget)
    if (out.via === 'tabs') toast.success(`Opened ${out.count} trial tab(s)`)
  }

  const inspect = (row, button) => {
    trialTrigger.current = button
    setInlineTarget({ ...trialTarget(row), session_id: row.session_id, trial_node_did: row.trial_node_did })
  }
  const navigable = order.ordered.filter((row) => row.trial_id)
  const currentIndex = inlineTarget ? navigable.findIndex((row) => row.trial_id === inlineTarget.trialId) : -1
  const moveTrial = (by) => {
    const row = navigable[currentIndex + by]
    if (row) inspect(row, trialTrigger.current)
  }
  const trialColumns = [
    { key: 'case_id', label: 'Case', render: (value, row) => row.trial_id ? jsx('button', { type: 'button', className: 'bench-session-link bench-mono', onClick: (e) => inspect(row, e?.currentTarget), children: value }) : jsx('span', { className: 'bench-mono', children: value }) },
    { key: 'cell_label', label: 'Model / cell' },
    { key: 'trial_index', label: 'Trial', render: (_v, row) => `#${row.trial_index}${row.attempt > 1 ? ` · attempt ${row.attempt}` : ''}` },
    { key: 'status', label: 'Status & stage', render: (_v, row) => {
      const b = slotClassBadge(row.status)
      return jsxs('div', { children: [jsx(Badge, { variant: b.variant, children: b.label }), row.stage_id || row.unmet_count > 0 ? jsx('div', { className: 'bench-muted', children: row.stage_id || `${row.unmet_count} unmet` }) : null] })
    } },
    { key: 'score_bp', label: 'Score', align: 'right', render: formatPassRate },
    { key: 'input_tokens', label: 'Activity', sortable: false, render: (_v, row) => jsxs('div', { children: [formatTokens(row.input_tokens, row.output_tokens), jsx('div', { className: 'bench-muted', children: trialContext(row) })] }) },
    { key: 'trial_id', label: 'Actions', sortable: false, render: (id, row) => id ? jsxs('div', { className: 'bench-group', children: [
      jsx(Button, { size: 'xs', variant: 'outline', onClick: (e) => inspect(row, e?.currentTarget), children: 'View session' }),
      supportsNativeTrialTabs(ctx) ? jsx(Button, { size: 'xs', variant: 'ghost', onClick: (e) => void watchTrial(row, e?.currentTarget), children: 'Open tab' }) : null,
    ] }) : '—' },
  ]

  return jsxs('div', {
    className: `bench-stack bench-run-detail${inlineTarget ? ' bench-reading' : ''}`,
    children: [
      jsxs('div', { className: 'bench-row', children: [jsx(Button, { size: 'sm', variant: 'ghost', onClick: onBack, children: '← Back to runs' }), jsx(LastUpdated, { at: updatedAt, loading: stream.status === 'loading' || stream.status === 'connecting' })] }),
      jsxs(Card, { children: [
        jsx(CardHeader, { children: jsxs('div', { className: 'bench-row', children: [
          jsxs('div', { className: 'bench-run-identity', children: [
            jsxs('div', { className: 'bench-group', children: [jsx('h2', { className: 'bench-detail-title', ref: titleRef, tabIndex: -1, children: runTitle }), jsx(Badge, { variant: badge.variant, children: badge.label })] }),
            jsx(CardDescription, { children: [selectedRun.split, formatTimestamp(selectedRun.created_at), ...modelLabels].filter(Boolean).join(' · ') }),
            jsx('div', { className: 'bench-muted bench-mono', children: selectedRun.run_id }),
          ] }),
          jsxs('div', { className: 'bench-group', children: [
            definition ? jsx(Button, { size: 'sm', variant: 'outline', onClick: onViewSuite, children: 'View suite cases' }) : null,
            pinPreview.ok ? jsx(Button, { size: 'sm', variant: 'outline', disabled: pinningBaseline, onClick: () => void onPinBaseline(pinPreview.payload), children: pinningBaseline ? 'Pinning…' : 'Pin as baseline' }) : null,
            active && !confirmCancel ? jsx(Button, { size: 'sm', variant: 'outline', onClick: () => setConfirmCancel(true), children: 'Cancel run' }) : null,
          ] }),
        ] }) }),
        jsx(CardContent, { children: jsxs('div', { className: 'bench-stack', children: [
          active && confirmCancel ? jsxs('div', { role: 'alert', className: 'bench-banner bench-banner-warn', children: [
            jsx('strong', { children: 'Cancel this run? Unfinished trials will stop.' }),
            jsxs('div', { className: 'bench-group', children: [
              jsx(Button, { size: 'sm', variant: 'outline', disabled: cancelling, onClick: () => setConfirmCancel(false), children: 'Keep running' }),
              jsx(Button, { size: 'sm', variant: 'destructive', disabled: cancelling, onClick: () => void cancelRun(), children: cancelling ? 'Cancelling…' : 'Confirm cancellation' }),
            ] }),
          ] }) : null,
          jsxs('div', { className: 'bench-detail-progress', children: [
            jsx(RunProgress, { slots: { ...merged.counts, planned: Math.max(merged.counts.planned, selectedRun.slots?.planned ?? 0) } }),
            jsxs('div', { className: 'bench-group', children: [
              stream.status === 'live' ? jsx('span', { className: 'bench-dot-live', 'aria-hidden': true }) : null,
              jsx('span', { className: 'bench-muted', role: 'status', title: stream.note ? errorText(stream.note) : undefined, children: STREAM_LABEL[stream.status] }),
              active && ['error', 'reconnecting', 'quiet'].includes(stream.status) ? jsx(Button, { size: 'xs', variant: 'outline', onClick: retryDetail, children: 'Reconnect' }) : null,
            ] }),
          ] }),
          stream.status === 'error' && stream.note ? jsx('div', { className: 'bench-muted', children: `Run stream: ${errorText(stream.note, 'No reason returned by the node.')}` }) : null,
          loadError ? jsx(ErrorState, { title: 'Could not refresh run details', message: loadError, onRetry: retryDetail }) : null,
          currentDetail?.error ? jsx('div', { className: 'bench-banner bench-banner-error', children: errorText(currentDetail.error) }) : null,
          selectedRun.divergences?.length ? jsx('div', { className: 'bench-banner bench-banner-warn', children: selectedRun.divergences.map((d) => errorText(d)).join(' · ') }) : null,
          jsxs(Grid, { minWidth: 120, children: [
            jsx(Stat, { label: 'Active trials', value: merged.counts.active, tone: merged.counts.active ? 'good' : 'neutral' }),
            jsx(Stat, { label: 'Passed', value: merged.counts.passed, tone: 'good' }),
            jsx(Stat, { label: 'Failed', value: merged.counts.failed, tone: merged.counts.failed ? 'bad' : 'neutral' }),
            jsx(Stat, { label: 'Not evidence', value: merged.counts.not_evidence }),
            jsx(Stat, { label: 'Mean score', value: formatPassRate(displayHeadlineBp), delta: formatTokens(merged.tokens.input, merged.tokens.output) }),
          ] }),
        ] }) }),
      ] }),
      !currentDetail && !loadError ? jsx(LoadingState, { label: 'Loading trials…' }) : null,
      inlineTarget ? jsx('div', { ref: inspectorRef, tabIndex: -1, children: jsx(InlineTrialInspector, {
        ctx, nodeDid, target: inlineTarget, row: inspectedTrial, onClose: () => setInlineTarget(null),
        index: currentIndex, total: navigable.length, moveTrial,
      }, inlineTarget.trialId) }) : null,
      currentDetail || merged.rows.length ? jsxs('section', { className: 'bench-stack', 'aria-label': 'Trials', hidden: Boolean(inlineTarget), children: [
        jsxs('div', { className: 'bench-row', children: [
          jsx('h2', { className: 'bench-detail-title', children: `Trials (${merged.rows.length})` }),
          supportsNativeTrialTabs(ctx) && merged.rows.some((r) => r.trial_id) ? jsx(Button, { size: 'sm', variant: 'outline', onClick: (e) => void openActiveTabs(e?.currentTarget), children: merged.counts.active ? 'Open active trials in tabs' : 'Open trials in tabs' }) : null,
        ] }),
        jsxs('div', { className: 'bench-run-controls', children: [
          jsxs('label', { className: 'bench-field', children: ['Find a trial', jsx(Input, { value: trialSearch, onChange: (e) => setTrialSearch(e.target.value), placeholder: 'Case, model, stage…' })] }),
          jsx(Select, { label: 'Trial status', value: slotFilter, onChange: setSlotFilter, options: [
            { value: 'all', label: `All trials (${merged.rows.length})` }, { value: 'active', label: `Active (${merged.counts.active})` },
            { value: 'failed', label: `Failed (${merged.counts.failed})` }, { value: 'passed', label: `Passed (${merged.counts.passed})` },
            { value: 'not_evidence', label: `Not evidence (${merged.counts.not_evidence})` },
          ] }),
          trialSearch || slotFilter !== 'all' ? jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => { setTrialSearch(''); setSlotFilter('all') }, children: 'Reset trial filters' }) : null,
        ] }),
        jsx(ResultTable, { label: 'Trial results', kind: 'trials', columns: trialColumns, order, rowKey: 'key', empty: merged.rows.length ? 'No trials match these filters.' : 'No trial data recorded yet.' }),
      ] }) : null,
    ],
  })
}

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

function BenchPage({ ctx }) {
  const [nodeDid, setNodeDid] = useState(() => resolveDataNodeDid(ctx))
  const [nodeLabel, setNodeLabel] = useState(() => ctx.shell?.selectedDeployment?.()?.label ?? '')
  const [tab, setTab] = useState('runs')
  const [launcherOpen, setLauncherOpen] = useState(false)
  const [launching, setLaunching] = useState(false)
  const returnTo = useRef('')
  const launchLock = useRef(null)
  // Share a synchronous lock between the drawer and the suite shortcut. A
  // late response on an old node must not unlock a newer launch.
  const beginLaunch = () => {
    if (launchLock.current || !nodeDid || nodeDid !== resolveDataNodeDid(ctx)) return null
    const token = {}
    launchLock.current = token
    setLaunching(true)
    return () => {
      if (launchLock.current !== token) return
      launchLock.current = null
      setLaunching(false)
    }
  }

  const [catalog, setCatalog] = useState({ node_did: '', definitions: [], profiles: [] })
  const [runs, setRuns] = useState([])
  const [loading, setLoading] = useState(false)
  const [updatedAt, setUpdatedAt] = useState(null)
  const [catalogError, setCatalogError] = useState('')
  const [runsError, setRunsError] = useState('')

  const [sourceFilter, setSourceFilter] = useState('all')
  const [splitFilter, setSplitFilter] = useState('validation')
  const [scorecardSearch, setScorecardSearch] = useState('')
  const [runQuery, setRunQuery] = useState('')
  const [historyStatus, setHistoryStatus] = useState('all')

  const [runColumns, setRunColumns] = useState({ model: true, split: false, mean: false, time: true })
  const [browser, setBrowser] = useState(emptyCatalogBrowser)
  const [selectedRunId, setSelectedRunId] = useState('')
  const [runFilter, setRunFilter] = useState(null)
  const [launcherDraft, setLauncherDraft] = useState(emptyLauncherDraft)

  const baselinesQ = useBenchQuery(ctx, BASELINES_SURFACE, LIST_BASELINES_TOOL, { enabled: Boolean(nodeDid) && tab === 'comparison', intervalMs: 30000 })
  const saveBaseline = useWrite(ctx, BASELINES_SURFACE, UPSERT_BASELINE_TOOL)

  const catalogGen = useRef(0)
  const runsGen = useRef(0)
  const runsInFlight = useRef(false)
  const [runsLoading, setRunsLoading] = useState(true)
  const evalReady = hasEvalPort(ctx)

  const refreshCatalog = useCallback(async () => {
    const mine = ++catalogGen.current
    const currentNode = resolveDataNodeDid(ctx)
    if (!currentNode || !evalReady) { setCatalog({ node_did: currentNode, definitions: [], profiles: [] }); setCatalogError(''); return }
    try {
      const cat = await ctx.eval.catalog()
      if (mine !== catalogGen.current) return
      if (resolveDataNodeDid(ctx) !== currentNode) return
      if (cat?.node_did && cat.node_did !== currentNode) throw new Error('The catalog belongs to a different node.')
      setCatalog(cat)
      setCatalogError('')
      const profilesList = cat?.profiles ?? []
      const validIds = new Set(profilesList.map((p) => p.profile_id))
      const firstNonOauth = profilesList.find((p) => p.enabled && !p.uses_node_oauth)?.profile_id
      const firstDef = (cat?.definitions ?? [])[0]
      setLauncherDraft((prev) => {
        const kept = prev.selectedProfileIds.filter((id) => validIds.has(id))
        return {
          ...prev,
          selectedProfileIds: !prev.selectedDefinitionId && firstNonOauth ? [firstNonOauth] : kept,
          selectedDefinitionId: prev.selectedDefinitionId || firstDef?.definition_id || '',
          selectedCaseId: prev.selectedCaseId || firstDef?.cases?.[0]?.case_id || '',
        }
      })
    } catch (err) {
      if (mine !== catalogGen.current) return
      setCatalog({ node_did: currentNode, definitions: [], profiles: [] })
      setCatalogError(`catalog: ${errorText(err)}`)
    }
  }, [ctx, evalReady])

  const refreshRuns = useCallback(async ({ background = false } = {}) => {
    if (background && runsInFlight.current) return
    const mine = ++runsGen.current
    const currentNode = resolveDataNodeDid(ctx)
    if (!currentNode || !evalReady) { setRuns([]); setRunsError(''); setRunsLoading(false); return }
    runsInFlight.current = true
    if (!background) setRunsLoading(true)
    try {
      const res = await ctx.eval.listRuns()
      if (mine !== runsGen.current) return
      if (resolveDataNodeDid(ctx) !== currentNode) return
      if (res?.node_did && res.node_did !== currentNode) throw new Error('The run list belongs to a different node.')
      setRuns(res?.runs ?? [])
      setRunsError('')
      setUpdatedAt(new Date())
    } catch (err) {
      if (mine !== runsGen.current) return
      setRunsError(errorText(err))
    } finally {
      if (mine === runsGen.current) { runsInFlight.current = false; setRunsLoading(false) }
    }
  }, [ctx, evalReady])

  const refreshAll = useCallback(async () => {
    const currentNode = resolveDataNodeDid(ctx)
    if (!currentNode) { setCatalog({ node_did: '', definitions: [], profiles: [] }); setRuns([]); setCatalogError(''); setRunsError(''); setLoading(false); return }
    setLoading(true)
    try {
      await Promise.all([refreshCatalog(), refreshRuns()])
    } finally {
      setLoading(false)
    }
  }, [ctx, refreshCatalog, refreshRuns])

  useEffect(() => {
    void refreshAll()
  }, [nodeDid, refreshAll])

  useEffect(() => {
    if (!nodeDid || !evalReady) return
    const interval = setInterval(() => { void refreshRuns({ background: true }) }, 5000)
    return () => clearInterval(interval)
  }, [nodeDid, evalReady, refreshRuns])

  useEffect(() => {
    if (typeof ctx.onEvent !== 'function') return undefined
    return ctx.onEvent('shell-changed', () => {
      const dep = ctx.shell?.selectedDeployment?.()
      const nextDid = resolveDataNodeDid(ctx)
      const nextLabel = dep?.label ?? ''
      setNodeLabel(nextLabel)
      if (nodeDid !== nextDid) {
        setNodeDid(nextDid)
        catalogGen.current += 1
        runsGen.current += 1
        returnTo.current = ''
        setLauncherOpen(false)
        launchLock.current = null
        setLaunching(false)
        setCatalog({ node_did: nextDid, definitions: [], profiles: [] })
        setRuns([])
        setCatalogError('')
        setRunsError('')
        setBrowser(emptyCatalogBrowser())
        setSelectedRunId('')
        setRunQuery('')
        setHistoryStatus('all')
        setUpdatedAt(null)
        setRunsLoading(true)
        runsInFlight.current = false
        setRunFilter(null)
        setLauncherDraft(emptyLauncherDraft())
      }
    })
  }, [ctx, nodeDid])

  const nodeBaselines = baselinesQ.data?.results ?? []
  const scorecard = useMemo(
    () => tab !== 'comparison' ? null : buildScorecardModel({ nodeBaselines, liveRuns: runs, catalogDefinitions: catalog?.definitions ?? [], sourceFilter, splitFilter, search: scorecardSearch }),
    [tab, nodeBaselines, runs, catalog, sourceFilter, splitFilter, scorecardSearch],
  )

  const definitions = catalog?.definitions ?? []
  const profileNames = useMemo(() => new Map((catalog?.profiles ?? []).map((p) => [p.profile_id, p.display_name || p.model_name])), [catalog])
  const selectedRun = runs.find((r) => r.run_id === selectedRunId)
  const openedRun = useRef(null)
  // Keep the selected summary available if it ages out of the run list.
  if (selectedRun) openedRun.current = { nodeDid, run: selectedRun }
  const detailRun = selectedRun || (openedRun.current?.nodeDid === nodeDid && openedRun.current.run.run_id === selectedRunId ? openedRun.current.run : null)
  const detailDefinition = definitions.find((d) => d.definition_id === detailRun?.definition_id)
  const openRun = (id) => { returnTo.current = ''; setSelectedRunId(id); setTab('runs') }

  const handleLaunchedRuns = (optimisticItems) => {
    if (nodeDid !== resolveDataNodeDid(ctx)) return
    setLauncherOpen(false)
    if (optimisticItems.length > 0) {
      const ids = new Set(optimisticItems.map((r) => r.run_id))
      setRuns((prev) => [...optimisticItems, ...prev.filter((r) => !ids.has(r.run_id))])
      openedRun.current = { nodeDid, run: optimisticItems[0] }
      setSelectedRunId(optimisticItems[0].run_id)
    }
    setRunFilter(null)
    setRunQuery('')
    setHistoryStatus('all')
    setTab('runs')
    void refreshRuns()
  }

  const handleQuickLaunchSingleCase = async (def, casePreview, profile) => {
    if (nodeDid !== resolveDataNodeDid(ctx) || launching) return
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
    if (!built.ok) { toast.error(built.error); return }
    const release = beginLaunch()
    if (!release) return
    try {
      const receipt = await ctx.eval.launch(built.request)
      if (nodeDid !== resolveDataNodeDid(ctx)) return
      toast.success(`Started 1 trial of ${casePreview.case_id} (${receipt.run_id})`)
      handleLaunchedRuns([buildOptimisticRunItem(receipt, built.request, catalog?.definitions, catalog?.profiles)])
    } catch (err) {
      toast.error(errorText(err))
    } finally {
      release()
    }
  }

  const handlePinBaseline = async (payload) => {
    if (nodeDid !== resolveDataNodeDid(ctx)) return
    try {
      await saveBaseline.write(payload)
      toast.success(`Pinned ${payload.model_label} (${formatPassRate(payload.pass_rate_bp)}) as BenchBaseline`)
    } catch (err) {
      toast.error(errorText(err))
    }
  }

  const openLauncherWithSuite = (suiteSlugOrId, profileId) => {
    if (launching) return
    const defs = catalog?.definitions ?? []
    const matched = defs.find((d) => d.definition_id === suiteSlugOrId) ?? defs.find((d) => normalizeSuiteCategory(d.definition_id, d.tags) === suiteSlugOrId)
    if (!matched) { toast.info(`Suite "${suiteSlugOrId}" is not installed on this node yet.`); return }
    setLauncherDraft((prev) => ({ ...prev, mode: 'full_suite', selectedDefinitionId: matched.definition_id, selectedCaseId: matched.cases?.[0]?.case_id || '', selectedCaseIds: [], selectedProfileIds: profileId ? [profileId] : prev.selectedProfileIds }))
    setLauncherOpen(true)
  }

  const activeCount = runs.filter(isLiveRun).length

  return jsx(Page, {
    title: 'Gents Bench',
    description: nodeDid ? `Evaluations · ${nodeLabel || 'Current node'}` : 'Connect a runtime node to browse evaluations.',
    actions: jsxs('div', {
      className: 'bench-group bench-page-actions',
      children: [
        jsx(LastUpdated, { at: updatedAt, loading: runsLoading }),
        jsx(Button, { size: 'sm', variant: 'outline', disabled: !nodeDid || loading, onClick: () => { void refreshAll(); if (tab === 'comparison') baselinesQ.refresh() }, children: 'Refresh' }),
        jsx(Button, { size: 'sm', variant: 'brand', disabled: !nodeDid || !evalReady || launching, onClick: () => setLauncherOpen((prev) => !prev), children: launcherOpen ? 'Hide Launcher' : 'New Run' }),
      ],
    }),
    children: jsxs('div', {
      className: 'gents-bench',
      children: [
        catalogError ? jsx(ErrorState, { title: 'Could not load eval catalog', message: catalogError, onRetry: () => void refreshCatalog() }) : null,
        launcherOpen ? jsx(LauncherDrawer, { ctx, nodeDid, catalog, draft: launcherDraft, setDraft: setLauncherDraft, submitting: launching, beginLaunch, onClose: () => setLauncherOpen(false), onLaunched: handleLaunchedRuns }) : null,
        jsx(Tabs, {
          value: tab,
          onChange: setTab,
          items: [
            {
              value: 'runs',
              label: activeCount > 0 ? `Runs · ${activeCount} live` : 'Runs',
              content: !nodeDid ? jsx(EmptyState, { title: 'No runtime node selected', message: 'Select a node to browse its eval runs.' })
                : !evalReady ? jsx(EmptyState, { title: 'Eval capability unavailable', message: 'This Desktop host does not provide eval access. Pinned baselines can still be viewed in Comparison.' })
                : detailRun ? jsx(RunDetailView, {
                  ctx, nodeDid, selectedRun: detailRun, profileNames, definition: detailDefinition,
                  onBack: () => { returnTo.current = selectedRunId; setSelectedRunId('') },
                  onViewSuite: () => { setBrowser({ ...emptyCatalogBrowser(), columns: browser.columns, view: 'groups', group: suiteGroup(detailDefinition).key, definition: detailRun.definition_id }); setTab('catalog') },
                  onRunsChanged: refreshRuns, onPinBaseline: handlePinBaseline, pinningBaseline: saveBaseline.pending,
                }, `${nodeDid}:${detailRun.run_id}`)
                : jsx(RunBrowser, {
                  runs, columns: runColumns, onColumns: setRunColumns, restoreRunId: returnTo.current, query: runQuery, onQuery: setRunQuery, status: historyStatus, onStatus: setHistoryStatus, runFilter,
                  onClearRunFilter: () => setRunFilter(null), onSelectRun: openRun, definitions, profileNames,
                  loading: runsLoading, error: runsError, onRetry: () => void refreshRuns(), onNewRun: () => setLauncherOpen(true),
                }),
            },
            {
              value: 'catalog',
              label: `Suites (${definitions.length})`,
              content: jsx(CatalogView, {
                ctx, nodeDid, catalog, browser, setBrowser, launching, loading,
                onQuickLaunchSingleCase: handleQuickLaunchSingleCase,
                onAddToLauncher: (defId, caseId) => { if (launching) return; setLauncherDraft((prev) => ({ ...prev, selectedCaseIds: [], mode: 'single_case', selectedDefinitionId: defId, selectedCaseId: caseId })); setLauncherOpen(true) },
                onLaunchSuite: (defId) => openLauncherWithSuite(defId, ''),
              }),
            },
            {
              value: 'comparison',
              label: 'Comparison',
              content: scorecard && jsx(ComparisonView, {
                scorecard, source: sourceFilter, onSource: setSourceFilter, split: splitFilter, onSplit: setSplitFilter,
                search: scorecardSearch, onSearch: setScorecardSearch, baselinesQ,
                onFilterToRuns: (filter) => { setRunFilter(filter); setRunQuery(''); setHistoryStatus('all'); setSelectedRunId(''); setTab('runs') },
                onNewRun: nodeDid && evalReady ? () => setLauncherOpen(true) : null,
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
  description: 'Follow live eval runs, explore run history and trial results, and browse eval suites.',
  register(ctx) {
    ctx.registerMany([
      { id: 'nav', area: NAV_AREA, order: 55, data: { id: 'bench:nav', label: 'Bench', icon: 'list', to: { name: 'plugin', pluginId: 'bench' }, placement: 'footer', order: 55 } },
      { id: 'page', area: PLUGIN_PAGE_AREA, render: () => jsx(BenchPage, { ctx }) },
    ])
  },
}
