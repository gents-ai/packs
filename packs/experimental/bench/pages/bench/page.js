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
  Fact,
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
  Table,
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
  return ctx?.eval?.nodeDid || ctx?.data?.nodeDid || ctx?.shell?.selectedDeployment?.()?.nodeDid || ''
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
      dedup.set(`${row.model_id}@${ckpt}::${cat}::${rowSplit}`, { ...row, checkpoint: ckpt, suite_category: cat })
    }
    for (const row of dedup.values()) {
      const model = ensureModel(`base:${row.model_id}@${row.checkpoint}`, {
        modelId: row.model_id,
        label: row.model_label || (row.checkpoint ? `${row.model_id} (${row.checkpoint})` : row.model_id),
        family: row.model_family || '',
        checkpoint: row.checkpoint,
        source: 'baseline',
      })
      const passed = Number.isInteger(row.passed_trials) ? row.passed_trials : 0
      const total = Number.isInteger(row.total_trials) ? row.total_trials : 0
      const passRateBp = total > 0 ? Math.round((passed / total) * 10000) : typeof row.pass_rate_bp === 'number' ? row.pass_rate_bp : null
      model.cells.set(row.suite_category, {
        suiteCategory: row.suite_category,
        passRateBp,
        headlineBp: typeof row.pass_rate_bp === 'number' ? row.pass_rate_bp : passRateBp,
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

  if (sourceFilter !== 'baselines') {
    const latestVersionByBucket = new Map()
    for (const run of liveRuns ?? []) {
      if (!run || run.status !== 'completed') continue
      if (splitFilter !== 'all' && (run.split || 'validation') !== splitFilter) continue
      const cat = normalizeSuiteCategory(run.definition_id, defTagsById.get(run.definition_id))
      const ver = Number.isInteger(run.comparability_version) ? run.comparability_version : 0
      for (const cell of Array.isArray(run.cells) ? run.cells : []) {
        const modelName = cell.model_name || cell.label || cell.inference_profile_id || cell.cell_id
        const bucket = `live:${cell.inference_profile_id || modelName}::${cat}`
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
        const modelKey = `live:${cell.inference_profile_id || modelName}`
        if (ver < (latestVersionByBucket.get(`${modelKey}::${cat}`) ?? 0)) continue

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
    const overallPassRateBp = trialsKnown ? Math.round((totalPassed / totalTrials) * 10000) : null
    const overallHeadlineBp = headlineWeight > 0 ? Math.round(headlineWeightedSum / headlineWeight) : overallPassRateBp

    rows.push({
      key: model.key,
      modelId: model.modelId,
      label: model.label,
      family: model.family,
      checkpoint: model.checkpoint,
      source: model.source,
      profileId: model.profileId,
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
      (def.tags ?? []).some((t) => String(t).toLowerCase().includes(needle))

    const cases = (def.cases ?? []).filter((c) => {
      if (split !== 'all' && c.split !== split) return false
      if (executionClass !== 'all' && c.execution_class?.kind !== executionClass) return false
      if (!needle || defMatches) return true
      if (String(c.case_id ?? '').toLowerCase().includes(needle)) return true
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

export function normalizeStreamEvent(raw) {
  if (!raw || typeof raw !== 'object') return { type: 'unknown', detail: null, message: '' }
  if (raw.kind === 'snapshot') return { type: 'snapshot', detail: raw.detail ?? null, message: '' }
  if (raw.kind === 'complete') return { type: 'complete', detail: null, message: '' }
  if (raw.kind === 'reconnecting') {
    const ms = raw.delay_ms
    return { type: 'reconnecting', detail: null, message: typeof ms === 'number' ? `Reconnecting in ${Math.max(1, Math.round(ms / 1000))}s…` : 'Reconnecting…' }
  }
  if (raw.kind === 'error') {
    return { type: 'error', detail: null, message: String(raw.message || raw.code || 'Stream error') }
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
        if (disposed) return
        const ev = normalizeStreamEvent(raw)
        if (ev.type === 'snapshot' && ev.detail) {
          onSnapshot?.(ev.detail)
          onStatus?.(ev.detail.active ? 'live' : 'completed', '')
          if (!ev.detail.active) { closeStream(); notifyOnce() }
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
      if (disposed) return
      onStatus?.('error', String(err?.message ?? err))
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

  const runIsActive = detail ? detail.active !== false : Boolean(listItem?.active)
  if (runIsActive) {
    for (const [slotKey, inflight] of Object.entries(progressSlots)) {
      if (!inflight || typeof inflight !== 'object') continue
      const key = `${inflight.cell_id}::${inflight.case_id}::${inflight.trial_index}`
      const existing = slotMap.get(key)
      const live = inflight.live ?? null
      const nextAttempt = inflight.attempt ?? existing?.attempt ?? 1
      const sameAttempt = existing && existing.attempt === nextAttempt
      slotMap.set(key, {
        key,
        cell_id: inflight.cell_id,
        cell_label: cellLabelById.get(inflight.cell_id) || inflight.cell_id,
        case_id: inflight.case_id,
        trial_index: inflight.trial_index ?? 0,
        attempt: nextAttempt,
        trial_id: inflight.trial_id || slotKey || (sameAttempt ? existing.trial_id : null),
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
    planned: rows.length || listItem?.slots?.planned || 0,
    active: rows.filter((r) => r.active).length,
    passed: rows.filter((r) => !r.active && r.status === 'pass').length,
    failed: rows.filter((r) => !r.active && r.status === 'fail').length,
    not_evidence: rows.filter((r) => !r.active && r.status === 'not_evidence').length,
    open: rows.filter((r) => !r.active && r.status === 'planned').length,
  }
  if (rows.length === 0 && listItem?.slots) {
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
  const passed = reportCell?.counts?.pass ?? run.slots?.passed ?? 0
  const scored = reportCell ? (reportCell.counts?.pass ?? 0) + (reportCell.counts?.fail ?? 0) : (run.slots?.scored ?? 0)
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
  'streamRun',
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
      error = String(err?.message ?? err)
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
      return { via: 'inline', count: 1, error: String(err?.message ?? err) }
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
        error = String(err?.message ?? err)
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
      jsx(Button, { size: 'xs', variant: value === val ? 'secondary' : 'outline', onClick: () => onChange(val), children: label }, val),
    ),
  })
}

function ScorecardCellButton({ bp, rateLabel, metaLabel, selected, onClick }) {
  const tone = heatmapTone(bp)
  const pct = typeof bp === 'number' ? Math.min(100, Math.max(0, bp / 100)) : 0
  return jsxs('button', {
    type: 'button',
    className: `bench-cell-btn bench-cell-${tone} ${selected ? 'bench-cell-selected' : ''}`,
    onClick,
    children: [
      jsx('span', { className: 'bench-cell-rate', children: rateLabel }),
      jsx('span', { className: 'bench-cell-meta', children: metaLabel }),
      jsx('div', { className: 'bench-cell-bar', children: jsx('div', { className: 'bench-cell-bar-fill', style: { width: `${pct}%` } }) }),
    ],
  })
}

function ScorecardView({
  scorecard,
  sourceFilter,
  setSourceFilter,
  splitFilter,
  setSplitFilter,
  search,
  setSearch,
  selectedCellKey,
  onSelectCellKey,
  onFilterToRuns,
  onOpenLauncherForSuite,
  onOpenLauncher,
}) {
  const selectedDetails = useMemo(() => {
    if (!selectedCellKey) return null
    const row = scorecard.rows.find((r) => r.key === selectedCellKey.modelKey)
    if (!row) return null
    const suite = selectedCellKey.suiteCategory ? scorecard.suites.find((s) => s.id === selectedCellKey.suiteCategory) : null
    const cell = selectedCellKey.suiteCategory
      ? row.cells[selectedCellKey.suiteCategory] ?? null
      : {
          passRateBp: row.overallPassRateBp,
          headlineBp: row.overallHeadlineBp,
          passedTrials: row.passedTrials,
          totalTrials: row.totalTrials,
          trialsKnown: row.trialsKnown,
          inputTokens: row.inputTokens,
          outputTokens: row.outputTokens,
          costUsdMicros: row.costUsdMicros,
          runIds: row.runIds,
        }
    return { row, suiteCategory: selectedCellKey.suiteCategory, suiteLabel: suite?.label || 'All Suites', cell }
  }, [scorecard, selectedCellKey])

  const formatCellRate = (cell) => {
    if (!cell) return '—'
    if (cell.trialsKnown && typeof cell.passRateBp === 'number') return formatPassRate(cell.passRateBp)
    return typeof cell.headlineBp === 'number' ? `${formatPassRate(cell.headlineBp)} score` : '—'
  }

  const formatCellMeta = (cell) => {
    if (!cell) return 'no data'
    const count = cell.trialsKnown ? `${cell.passedTrials}/${cell.totalTrials}` : `${cell.runIds.length} run(s)`
    const extra = cell.trialsKnown && typeof cell.headlineBp === 'number' && cell.headlineBp !== cell.passRateBp
      ? `score ${formatPassRate(cell.headlineBp)}`
      : formatTokens(cell.inputTokens, cell.outputTokens)
    return `${count} · ${extra}`
  }

  return jsxs('div', {
    className: 'bench-stack',
    children: [
      jsxs(Grid, {
        minWidth: 180,
        children: [
          jsx(Stat, { label: 'Top Measured Score', value: formatPassRate(scorecard.stats.topBp), delta: scorecard.stats.topLabel, tone: scorecard.stats.topBp !== null ? 'good' : 'neutral' }),
          jsx(Stat, { label: 'Live Node Runs', value: scorecard.stats.liveRunsTotal, delta: `${scorecard.stats.completedRunsCount} completed · ${scorecard.stats.activeRunsCount} active`, tone: scorecard.stats.activeRunsCount > 0 ? 'good' : 'neutral' }),
          jsx(Stat, { label: 'Installed Suites', value: scorecard.stats.installedSuites, delta: `${scorecard.suites.length} matrix columns` }),
          jsx(Stat, { label: 'Pinned Baselines', value: scorecard.stats.nodeBaselineCount, delta: 'Node BenchBaseline docs' }),
        ],
      }),

      jsxs('div', {
        className: 'bench-row',
        children: [
          jsx(FilterButtons, {
            value: sourceFilter,
            onChange: setSourceFilter,
            options: [['all', 'All'], ['live', 'Live Runs'], ['baselines', 'Pinned Baselines']],
          }),
          jsxs('div', {
            className: 'bench-group',
            children: [
              jsx(Select, {
                label: 'Split',
                value: splitFilter,
                onChange: setSplitFilter,
                options: [
                  { value: 'validation', label: 'validation' },
                  { value: 'train', label: 'train' },
                  { value: 'all', label: 'all splits' },
                ],
              }),
              jsx(Input, { value: search, onChange: (e) => setSearch(e.target.value), placeholder: 'Filter models…' }),
            ],
          }),
        ],
      }),

      scorecard.rows.length === 0
        ? jsx(EmptyState, {
            title: 'No measured benchmark results yet',
            message: 'Run an evaluation on this node or pin a completed run as a BenchBaseline to populate the Model × Suite scorecard.',
            action: jsx(Button, { size: 'sm', variant: 'brand', onClick: onOpenLauncher, children: 'Launch Benchmark Run' }),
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
                      ...scorecard.suites.map((s) => jsx('th', { title: s.label, children: s.shortLabel || s.label }, s.id)),
                    ],
                  }),
                }),
                jsx('tbody', {
                  children: scorecard.rows.map((row) =>
                    jsxs('tr', {
                      children: [
                        jsxs('td', {
                          className: 'bench-col-model',
                          children: [
                            jsxs('div', {
                              className: 'bench-group',
                              children: [
                                jsx('strong', { children: row.label }),
                                jsx(Badge, { variant: row.source === 'live' ? 'brand' : 'success', children: row.source === 'live' ? 'LIVE' : 'PINNED' }),
                                row.checkpoint ? jsx(Badge, { variant: 'purple', children: row.checkpoint }) : null,
                              ],
                            }),
                            jsx('div', {
                              className: 'bench-muted',
                              children: [
                                row.family || null,
                                row.trialsKnown ? `${row.passedTrials}/${row.totalTrials} passed` : `${row.runIds.length} run(s)`,
                                formatTokens(row.inputTokens, row.outputTokens),
                                row.costUsdMicros !== null ? formatCostUsd(row.costUsdMicros) : null,
                              ].filter(Boolean).join(' · '),
                            }),
                          ],
                        }),
                        jsx('td', {
                          children: jsx(ScorecardCellButton, {
                            bp: row.overallBp,
                            rateLabel: row.trialsKnown ? formatPassRate(row.overallPassRateBp) : `${formatPassRate(row.overallHeadlineBp)} score`,
                            metaLabel: row.trialsKnown
                              ? `${row.passedTrials}/${row.totalTrials} · ${formatTokens(row.inputTokens, row.outputTokens)}`
                              : `${row.runIds.length} run(s) · ${formatTokens(row.inputTokens, row.outputTokens)}`,
                            selected: selectedCellKey?.modelKey === row.key && !selectedCellKey?.suiteCategory,
                            onClick: () => onSelectCellKey({ modelKey: row.key, suiteCategory: '' }),
                          }),
                        }),
                        ...scorecard.suites.map((suite) => {
                          const cell = row.cells[suite.id] ?? null
                          return jsx('td', {
                            children: jsx(ScorecardCellButton, {
                              bp: cellDisplayBp(cell),
                              rateLabel: formatCellRate(cell),
                              metaLabel: formatCellMeta(cell),
                              selected: selectedCellKey?.modelKey === row.key && selectedCellKey?.suiteCategory === suite.id,
                              onClick: () => onSelectCellKey({ modelKey: row.key, suiteCategory: suite.id }),
                            }),
                          }, suite.id)
                        }),
                      ],
                    }, row.key),
                  ),
                }),
              ],
            }),
          }),

      selectedDetails
        ? jsxs(Card, {
            children: [
              jsxs(CardHeader, {
                children: [
                  jsx(CardTitle, { children: `${selectedDetails.row.label} — ${selectedDetails.suiteLabel}` }),
                  jsx(CardDescription, {
                    children: selectedDetails.cell
                      ? [
                          selectedDetails.cell.trialsKnown
                            ? `Pass rate ${formatPassRate(selectedDetails.cell.passRateBp)} (${selectedDetails.cell.passedTrials}/${selectedDetails.cell.totalTrials} trials)`
                            : `${selectedDetails.cell.runIds.length} multi-cell run(s)`,
                          typeof selectedDetails.cell.headlineBp === 'number' ? `Mean score ${formatPassRate(selectedDetails.cell.headlineBp)}` : null,
                          formatTokens(selectedDetails.cell.inputTokens, selectedDetails.cell.outputTokens),
                          selectedDetails.cell.costUsdMicros !== null ? formatCostUsd(selectedDetails.cell.costUsdMicros) : null,
                        ].filter(Boolean).join(' · ')
                      : 'No recorded trials for this model and suite yet.',
                  }),
                ],
              }),
              jsx(CardContent, {
                children: jsxs('div', {
                  className: 'bench-group',
                  children: [
                    selectedDetails.cell?.runIds?.length
                      ? jsx(Button, {
                          size: 'sm',
                          variant: 'brand',
                          onClick: () => onFilterToRuns({ suiteCategory: selectedDetails.suiteCategory, modelLabel: selectedDetails.row.label, runIds: selectedDetails.cell.runIds }),
                          children: `Filter ${selectedDetails.cell.runIds.length} Matching Run(s)`,
                        })
                      : selectedDetails.suiteCategory
                        ? jsx(Button, { size: 'sm', variant: 'outline', onClick: () => onFilterToRuns({ suiteCategory: selectedDetails.suiteCategory, modelLabel: '', runIds: [] }), children: 'Filter Live Runs by Suite' })
                        : null,
                    selectedDetails.suiteCategory
                      ? jsx(Button, { size: 'sm', variant: 'secondary', onClick: () => onOpenLauncherForSuite(selectedDetails.suiteCategory, selectedDetails.row.profileId), children: `Launch ${selectedDetails.suiteLabel}` })
                      : null,
                    jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => onSelectCellKey(null), children: 'Clear Selection' }),
                  ],
                }),
              }),
            ],
          })
        : null,

      scorecard.chartData.length > 0
        ? jsx(BarChart, { title: 'Overall Measured Score by Model (%)', data: scorecard.chartData, x: 'model', y: 'score', height: 220 })
        : null,
    ],
  })
}

function CaseInspectorPanel({ ctx, nodeDid, selectedDef, selectedCasePreview, profiles, defaultProfileId, onQuickLaunchSingleCase, onAddToLauncher }) {
  const [detail, setDetail] = useState(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [launching, setLaunching] = useState(false)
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
        if (mine === reqGen.current) setDetail(res)
      } catch (err) {
        if (mine === reqGen.current) { setDetail(null); setError(String(err?.message ?? err)) }
      } finally {
        if (mine === reqGen.current) setLoading(false)
      }
    })()
  }, [ctx, definitionId, caseId, nodeDid])

  if (!selectedDef || !selectedCasePreview) {
    return jsx(EmptyState, { title: 'Pick any case to inspect', message: 'Select a case on the left to read its exact outcome prompt, fixtures, continuations, and check criteria.' })
  }

  const enabledProfiles = (profiles ?? []).filter((p) => p.enabled)
  const nonOauthDefault = enabledProfiles.find((p) => !p.uses_node_oauth) ?? null
  const chosenProfile = enabledProfiles.find((p) => p.profile_id === quickProfileId) ?? nonOauthDefault ?? enabledProfiles[0] ?? null

  const runOneAndWatch = async () => {
    if (!chosenProfile) { toast.error('No enabled inference profile is configured on this node.'); return }
    setLaunching(true)
    try { await onQuickLaunchSingleCase(selectedDef, selectedCasePreview, chosenProfile) } finally { setLaunching(false) }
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
                    jsx(Button, { size: 'sm', variant: 'brand', disabled: launching || selectedDef.host_bash || !chosenProfile, onClick: () => void runOneAndWatch(), children: launching ? 'Launching…' : 'Run 1 Trial & Watch Live' }),
                    jsx(Button, { size: 'sm', variant: 'outline', onClick: () => onAddToLauncher(definitionId, caseId), children: 'Configure in Launcher' }),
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
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Split & Reducer' }), jsx(Fact, { mono: true, children: `${detail?.split ?? selectedCasePreview.split} · ${detail?.reducer ?? '—'}` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Stages & Checks' }), jsx(Fact, { children: `${selectedCasePreview.stage_count} stages · ${selectedCasePreview.acceptance_check_count} acc · ${selectedCasePreview.development_check_count} dev` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Tags' }), jsx('div', { className: 'bench-group', children: (detail?.tags ?? selectedDef.tags ?? []).length ? (detail?.tags ?? selectedDef.tags).map((t) => jsx(Badge, { variant: 'outline', children: t }, t)) : jsx(Fact, {}) })] }),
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

function CatalogView({ ctx, nodeDid, catalog, selectedDefId, selectedCaseId, onSelectCase, onQuickLaunchSingleCase, onAddToLauncher, onLaunchSuite }) {
  const [search, setSearch] = useState('')
  const [splitFilter, setSplitFilter] = useState('all')
  const [classFilter, setClassFilter] = useState('all')

  const filtered = useMemo(() => filterCatalogDefinitions(catalog?.definitions ?? [], { search, split: splitFilter, executionClass: classFilter }), [catalog, search, splitFilter, classFilter])
  const selectedDef = (catalog?.definitions ?? []).find((d) => d.definition_id === selectedDefId) ?? filtered[0] ?? null
  const selectedCasePreview =
    selectedDef?.cases?.find((c) => c.case_id === selectedCaseId) ??
    filtered.find((d) => d.definition_id === selectedDef?.definition_id)?.filteredCases?.[0] ??
    selectedDef?.cases?.[0] ??
    null
  const defaultProfileId = (catalog?.profiles ?? []).find((p) => p.enabled && !p.uses_node_oauth)?.profile_id ?? ''

  if (!hasEvalPort(ctx)) {
    return jsx(EmptyState, { title: 'Eval capability unavailable', message: 'Connect a Desktop host that enables the "eval" page capability to browse installed eval definitions.' })
  }

  return jsxs('div', {
    className: 'bench-split',
    children: [
      jsxs('div', {
        className: 'bench-panel',
        children: [
          jsx(Input, { value: search, onChange: (e) => setSearch(e.target.value), placeholder: 'Search suites, cases, prompts…' }),
          jsxs('div', {
            className: 'bench-fields',
            children: [
              jsx(Select, { label: 'Split', value: splitFilter, onChange: setSplitFilter, options: [{ value: 'all', label: 'All splits' }, { value: 'validation', label: 'validation' }, { value: 'train', label: 'train' }] }),
              jsx(Select, { label: 'Execution class', value: classFilter, onChange: setClassFilter, options: [{ value: 'all', label: 'All classes' }, { value: 'pooled', label: 'Pooled' }, { value: 'isolated', label: 'Isolated' }, { value: 'multi_node', label: 'Multi-Node' }] }),
            ],
          }),
          filtered.length === 0
            ? jsx(EmptyState, { title: 'No matching suites', message: 'Install an eval suite pack on this node or broaden the search filter.' })
            : filtered.map((def) =>
                jsxs('div', {
                  className: 'bench-suite',
                  children: [
                    jsxs('div', {
                      className: 'bench-suite-head',
                      children: [
                        jsxs('div', {
                          children: [
                            jsx('strong', { children: def.title || def.definition_id }),
                            jsx('div', { className: 'bench-muted bench-mono', children: `${def.definition_id} · ${def.filteredCases.length}/${def.case_count}${def.held_out_case_count ? ` (${def.held_out_case_count} held_out)` : ''}` }),
                            jsxs('div', { className: 'bench-group', style: { marginTop: 4 }, children: [jsx(ExecBadge, { execClass: def.execution_class }), def.host_bash ? jsx(Badge, { variant: 'destructive', children: 'CLI only' }) : null] }),
                          ],
                        }),
                        jsx(Button, { size: 'xs', variant: 'outline', disabled: def.host_bash, onClick: () => onLaunchSuite(def.definition_id), children: 'Suite' }),
                      ],
                    }),
                    jsx('div', {
                      children: def.filteredCases.map((c) => {
                        const active = selectedDef?.definition_id === def.definition_id && selectedCasePreview?.case_id === c.case_id
                        return jsxs('button', {
                          type: 'button',
                          className: `bench-item ${active ? 'bench-item-active' : ''}`,
                          onClick: () => onSelectCase(def.definition_id, c.case_id),
                          children: [
                            jsxs('div', { className: 'bench-row', children: [jsx('span', { className: 'bench-mono', children: c.case_id }), jsx(ExecBadge, { execClass: c.execution_class })] }),
                            c.stage_previews?.[0]?.preview ? jsx('div', { className: 'bench-preview', children: c.stage_previews[0].preview }) : null,
                            jsx('div', { className: 'bench-muted', children: `${c.split} · ${c.stage_count} stages · ${c.acceptance_check_count} acc` }),
                          ],
                        }, c.case_id)
                      }),
                    }),
                  ],
                }, def.definition_id),
              ),
        ],
      }),
      jsx(CaseInspectorPanel, { ctx, nodeDid, selectedDef, selectedCasePreview, profiles: catalog?.profiles ?? [], defaultProfileId, onQuickLaunchSingleCase, onAddToLauncher }),
    ],
  })
}

function LauncherDrawer({ ctx, nodeDid, catalog, draft, setDraft, onClose, onLaunched }) {
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')

  const definitions = catalog?.definitions ?? []
  const profiles = catalog?.profiles ?? []
  const selectedDef = definitions.find((d) => d.definition_id === draft.selectedDefinitionId) ?? definitions[0] ?? null
  const casesForDef = selectedDef?.cases ?? []
  const effectiveCaseId = casesForDef.some((c) => c.case_id === draft.selectedCaseId) ? draft.selectedCaseId : casesForDef[0]?.case_id ?? ''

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
    setSubmitting(true)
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
        className: 'bench-row',
        children: [
          jsxs('div', { children: [jsx('strong', { children: 'Launch Benchmark Run' }), jsx('div', { className: 'bench-muted', children: 'Executes on the connected node supervisor; trials survive window close.' })] }),
          jsx(Button, { size: 'xs', variant: 'ghost', onClick: onClose, children: 'Close' }),
        ],
      }),
      error ? jsx('div', { role: 'alert', className: 'bench-banner bench-banner-error', children: error }) : null,
      jsx(FilterButtons, {
        value: draft.mode,
        onChange: (modeVal) => setDraft((prev) => ({ ...prev, mode: modeVal, selectedCaseId: modeVal === 'single_case' ? effectiveCaseId : prev.selectedCaseId })),
        options: [['single_case', 'Single Case'], ['selected_cases', 'Selected Cases'], ['full_suite', 'Full Suite'], ['batch', 'Multi-Suite Batch']],
      }),

      jsxs('div', {
        className: 'bench-launcher-grid',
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
                                  jsxs('div', { className: 'bench-group', children: [jsx('input', { type: 'checkbox', checked, onChange: () => setDraft((prev) => ({ ...prev, selectedCaseIds: toggleInList(prev.selectedCaseIds, c.case_id) })) }), jsx('span', { className: 'bench-mono', children: c.case_id })] }),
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
              !preview.ok ? jsx('div', { className: 'bench-muted', children: preview.error }) : null,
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

  const runId = target?.runId ?? ''
  const trialId = target?.trialId ?? ''

  const load = useCallback(async () => {
    const mine = ++reqGen.current
    setDetail(null)
    setError('')
    if (!runId || !trialId || !ctx?.eval?.trialDetail) { setLoading(false); return }
    setLoading(true)
    try {
      const res = await ctx.eval.trialDetail(runId, trialId)
      if (mine === reqGen.current) setDetail(res)
    } catch (err) {
      if (mine === reqGen.current) { setDetail(null); setError(String(err?.message ?? err)) }
    } finally {
      if (mine === reqGen.current) setLoading(false)
    }
  }, [ctx, runId, trialId])

  useEffect(() => { setExpandedStage(''); void load() }, [load])

  const orderedVerdicts = useMemo(() => {
    const rank = (cls) => (cls === 'fail' ? 0 : cls === 'not_evidence' ? 1 : cls === 'unknown' ? 2 : 3)
    return (detail?.verdicts ?? [])
      .map((v) => ({ ...v, evidenceClass: classifyVerdictOutcome(v.kind, v.provider_reason) }))
      .sort((a, b) => rank(a.evidenceClass) - rank(b.evidenceClass) || String(a.stage_id ?? '').localeCompare(String(b.stage_id ?? '')))
  }, [detail])

  return jsxs('section', {
    className: 'bench-inspector',
    'aria-label': 'Inline Trial Inspector',
    children: [
      jsxs('div', {
        className: 'bench-row',
        children: [
          jsxs('div', {
            children: [
              jsxs('div', {
                className: 'bench-group',
                children: [
                  jsx('strong', { className: 'bench-mono', children: target.caseId || trialId }),
                  detail?.outcome_kind ? jsx(Badge, { variant: slotClassBadge(detail.outcome_kind).variant, children: slotClassBadge(detail.outcome_kind).label }) : null,
                  typeof detail?.score_bp === 'number' ? jsx(Badge, { variant: 'outline', children: formatPassRate(detail.score_bp) }) : null,
                ],
              }),
              jsx('div', { className: 'bench-muted bench-mono', children: `run ${runId} · trial ${trialId}${target.cellId ? ` · cell ${target.cellId}` : ''}` }),
            ],
          }),
          jsxs('div', { className: 'bench-group', children: [jsx(Button, { size: 'xs', variant: 'outline', onClick: () => void load(), children: 'Refresh' }), jsx(Button, { size: 'xs', variant: 'ghost', onClick: onClose, children: 'Close' })] }),
        ],
      }),
      !supportsNativeTrialTabs(ctx) ? jsx('div', { className: 'bench-banner', children: 'Native Desktop trial tabs are unavailable in this host; showing the inline Trial Inspector.' }) : null,
      loading && !detail ? jsx(LoadingState, { label: 'Loading trial detail…' }) : null,
      error ? jsx(ErrorState, { title: 'Could not load trial detail', message: error, onRetry: () => void load() }) : null,

      detail
        ? jsxs('div', {
            className: 'bench-stack',
            children: [
              jsxs(Grid, {
                minWidth: 160,
                children: [
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Trial / Attempt' }), jsx(Fact, { mono: true, children: `#${detail.trial_index} · attempt ${detail.attempt}` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Verdicts' }), jsx(Fact, { children: `${orderedVerdicts.filter((v) => v.evidenceClass === 'pass').length} pass · ${orderedVerdicts.filter((v) => v.evidenceClass === 'fail').length} fail · ${orderedVerdicts.filter((v) => v.evidenceClass === 'not_evidence').length} not_evidence` })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Tokens' }), jsx(Fact, { children: formatTokens(detail.transcript?.usage?.input_tokens ?? detail.evidence?.live?.input_tokens, detail.transcript?.usage?.output_tokens ?? detail.evidence?.live?.output_tokens) })] }),
                  jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Elapsed / Tools' }), jsx(Fact, { children: `${formatDurationSecs(detail.evidence?.live?.elapsed_secs)} · ${detail.evidence?.live?.tool_calls ?? '—'} tools` })] }),
                ],
              }),
              detail.trial_home
                ? jsxs('div', { children: [jsx('div', { className: 'bench-label', children: 'Trial Home (on node)' }), jsx(Fact, { mono: true, title: detail.trial_home, children: detail.trial_home })] })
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
              jsxs('div', {
                children: [
                  jsx('div', { className: 'bench-label', style: { marginBottom: 6 }, children: 'Retained Transcript' }),
                  detail.transcript?.stages?.length
                    ? jsx('div', {
                        className: 'bench-stack',
                        children: detail.transcript.stages.map((st, idx) => {
                          const key = `${st.request_id}-${idx}`
                          const isOpen = expandedStage === key
                          return jsxs('div', {
                            className: 'bench-stage',
                            children: [
                              jsxs('div', {
                                className: 'bench-row',
                                children: [
                                  jsxs('div', { className: 'bench-group', children: [jsx(Badge, { variant: 'secondary', children: `Request ${idx + 1}` }), jsx('span', { className: 'bench-mono', children: st.request_id }), st.lifecycle_state ? jsx(Badge, { variant: 'outline', children: st.lifecycle_state }) : null] }),
                                  jsxs('div', {
                                    className: 'bench-group',
                                    children: [
                                      jsx('span', { className: 'bench-muted', children: `${st.model_turns ?? 0}t · ${st.tool_calls?.total ?? 0} tools · ${formatTokens(st.usage?.input_tokens, st.usage?.output_tokens)}` }),
                                      jsx(Button, { size: 'xs', variant: 'outline', onClick: () => setExpandedStage(isOpen ? '' : key), children: isOpen ? 'Hide Output' : 'Show Output' }),
                                    ],
                                  }),
                                ],
                              }),
                              isOpen ? jsx('pre', { className: 'bench-code', children: prettyJson(st.final_output ?? st.outputs ?? st, 12000) }) : null,
                            ],
                          }, key)
                        }),
                      })
                    : jsx('div', { className: 'bench-banner', children: detail.transcript_unavailable_reason || 'Transcript is not available for this trial.' }),
                ],
              }),
            ],
          })
        : null,
    ],
  })
}

function LiveRunsView({ ctx, nodeDid, runs, catalogDefinitions, selectedRunId, onSelectRun, runFilter, onClearRunFilter, onRunsChanged, onPinBaseline, pinningBaseline }) {
  const [detail, setDetail] = useState(null)
  const [streamStatus, setStreamStatus] = useState('idle')
  const [streamNote, setStreamNote] = useState('')
  const [streamNonce, setStreamNonce] = useState(0)
  const [slotFilter, setSlotFilter] = useState('all')
  const [cancelling, setCancelling] = useState(false)
  const [inlineTarget, setInlineTarget] = useState(null)

  const onRunsChangedRef = useRef(onRunsChanged)
  onRunsChangedRef.current = onRunsChanged
  const defTagsById = useMemo(() => new Map((catalogDefinitions ?? []).map((d) => [d.definition_id, d.tags ?? []])), [catalogDefinitions])

  const filteredRuns = useMemo(() => {
    if (!runFilter) return runs
    return (runs ?? []).filter((run) => {
      if (runFilter.runIds?.length > 0) return runFilter.runIds.includes(run.run_id)
      if (runFilter.suiteCategory) return normalizeSuiteCategory(run.definition_id, defTagsById.get(run.definition_id)) === runFilter.suiteCategory
      return true
    })
  }, [runs, runFilter, defTagsById])

  const selectedRun = useMemo(() => {
    if (runFilter) return filteredRuns.find((r) => r.run_id === selectedRunId) ?? filteredRuns[0] ?? null
    return (runs ?? []).find((r) => r.run_id === selectedRunId) ?? filteredRuns[0] ?? null
  }, [runFilter, filteredRuns, runs, selectedRunId])

  const activeRunId = selectedRun?.run_id ?? ''
  const activeRunIsLive = Boolean(selectedRun?.active || selectedRun?.status === 'running')

  // Reset run-scoped detail & inline inspector ONLY when the selected run or node changes (no blank flash on completion).
  useEffect(() => {
    setDetail(null)
    setInlineTarget(null)
    setStreamNote('')
  }, [activeRunId, nodeDid])

  useEffect(() => {
    if (!activeRunId || !hasEvalPort(ctx)) { setStreamStatus('idle'); return }
    let disposed = false

    const loadOnce = async (statusOverride) => {
      try {
        const snap = await ctx.eval.runDetail(activeRunId)
        if (disposed) return
        setDetail(snap)
        setStreamStatus(statusOverride || 'snapshot')
        setStreamNote('')
      } catch (err) {
        if (disposed) return
        setStreamStatus('error')
        setStreamNote(String(err?.message ?? err))
      }
    }

    if (activeRunIsLive) {
      return subscribeRunStream(ctx.eval, activeRunId, {
        onSnapshot: (snap) => setDetail(snap),
        onStatus: (status, note) => { setStreamStatus(status); setStreamNote(note) },
        onTerminal: () => onRunsChangedRef.current?.(),
        onFallbackLoad: (statusOverride) => void loadOnce(statusOverride),
      })
    }
    void loadOnce('snapshot')
    return () => { disposed = true }
  }, [ctx, activeRunId, activeRunIsLive, nodeDid, streamNonce])

  const currentDetail = detail?.run_id === activeRunId ? detail : null
  const merged = useMemo(() => mergeRunSlots(currentDetail, selectedRun), [currentDetail, selectedRun])
  const visibleRows = useMemo(() => filterTrialRows(merged.rows, slotFilter), [merged.rows, slotFilter])
  const displayHeadlineBp = liveReportHeadlineBp(currentDetail) ?? selectedRun?.headline_bp ?? null
  const pinPreview = useMemo(() => (selectedRun ? buildBaselineFromRun(selectedRun, currentDetail, defTagsById.get(selectedRun.definition_id)) : { ok: false }), [selectedRun, currentDetail, defTagsById])

  const cancelRun = async () => {
    if (!selectedRun) return
    setCancelling(true)
    try {
      const receipt = await ctx.eval.cancel(selectedRun.run_id)
      toast.info(receipt?.cancelled ? `Cancellation requested for ${selectedRun.run_id}` : `Run ${selectedRun.run_id} was already stopped`)
      onRunsChangedRef.current?.()
    } catch (err) {
      toast.error(String(err?.message ?? err))
    } finally {
      setCancelling(false)
    }
  }

  const trialTarget = (row) => ({
    runId: selectedRun.run_id,
    trialId: row.trial_id,
    caseId: row.case_id,
    definitionId: selectedRun.definition_id,
    cellId: row.cell_id,
  })

  const watchTrial = async (row) => {
    if (!selectedRun || !row?.trial_id) return
    const out = await openTrialTabWithFallback(ctx, trialTarget(row), (t) => setInlineTarget(t))
    if (out.via === 'tab') toast.success(`Opened ${row.case_id} in a Desktop tab`)
    else if (out.error) toast.info(`Opened inline inspector (${out.error})`)
  }

  const openActiveTabs = async () => {
    if (!selectedRun) return
    const active = merged.rows.filter((r) => r.active && r.trial_id)
    const chosen = (active.length > 0 ? active : merged.rows.filter((r) => r.trial_id)).slice(0, 8)
    const out = await openActiveTrialTabsWithFallback(ctx, chosen.map(trialTarget), (first) => setInlineTarget(first))
    if (out.via === 'tabs') toast.success(`Opened ${out.count} trial tab(s)`)
    else if (out.via === 'inline') toast.info(out.error || 'Native trial tabs unavailable; opened inline Trial Inspector')
  }

  if (!hasEvalPort(ctx)) {
    return jsx(EmptyState, { title: 'Eval capability unavailable', message: 'Connect a Desktop host that enables the "eval" page capability to watch live runs.' })
  }

  const trialColumns = [
    { key: 'case_id', label: 'Case', render: (val) => jsx('span', { className: 'bench-mono', children: val }) },
    { key: 'cell_label', label: 'Model / Cell' },
    { key: 'trial_index', label: 'Trial', render: (_v, row) => jsx('span', { className: 'bench-mono', children: `#${row.trial_index} (a${row.attempt})` }) },
    {
      key: 'status',
      label: 'Status & Stage',
      render: (_v, row) => {
        const b = slotClassBadge(row.status)
        return jsxs('div', {
          children: [
            jsx(Badge, { variant: b.variant, children: b.label }),
            row.stage_id ? jsx('div', { className: 'bench-muted bench-mono', children: row.stage_id }) : row.unmet_count > 0 ? jsx('div', { className: 'bench-muted', children: `${row.unmet_count} unmet` }) : null,
          ],
        })
      },
    },
    { key: 'score_bp', label: 'Score', align: 'right', render: (val) => jsx('span', { className: 'bench-mono', children: formatPassRate(val) }) },
    {
      key: 'input_tokens',
      label: 'Activity',
      render: (_v, row) =>
        jsxs('div', {
          children: [
            jsx('div', { children: formatTokens(row.input_tokens, row.output_tokens) }),
            jsx('div', { className: 'bench-muted', children: [row.elapsed_secs != null ? formatDurationSecs(row.elapsed_secs) : null, row.model_turns != null ? `${row.model_turns}t` : null, row.tool_calls != null ? `${row.tool_calls} tools` : null, row.last_tool || null].filter(Boolean).join(' · ') || '—' }),
          ],
        }),
    },
    {
      key: 'trial_id',
      label: 'Actions',
      render: (_v, row) =>
        jsxs('div', {
          className: 'bench-group',
          children: [
            jsx(Button, { size: 'xs', variant: row.active ? 'brand' : 'outline', disabled: !row.trial_id, onClick: () => void watchTrial(row), children: 'Watch in Tab' }),
            jsx(Button, { size: 'xs', variant: 'ghost', disabled: !row.trial_id, onClick: () => setInlineTarget(trialTarget(row)), children: 'Inspect' }),
          ],
        }),
    },
  ]

  return jsxs('div', {
    className: 'bench-split',
    children: [
      jsxs('div', {
        className: 'bench-panel',
        children: [
          runFilter
            ? jsxs('div', { className: 'bench-banner', children: [jsx('span', { children: `Filtered: ${runFilter.modelLabel || runFilter.suiteCategory || 'Scorecard'}` }), jsx(Button, { size: 'xs', variant: 'ghost', onClick: onClearRunFilter, children: 'Clear' })] })
            : null,
          filteredRuns.length === 0
            ? jsx(EmptyState, { title: 'No eval runs', message: runFilter ? 'No runs match the active Scorecard filter.' : 'Launch a single case or suite from Catalog or the Launcher drawer.' })
            : filteredRuns.map((run) => {
                const badge = runStatusBadge(run.status)
                return jsxs('button', {
                  type: 'button',
                  className: `bench-item bench-run-item ${selectedRun?.run_id === run.run_id ? 'bench-item-active' : ''}`,
                  onClick: () => onSelectRun(run.run_id),
                  children: [
                    jsxs('div', {
                      className: 'bench-row',
                      children: [
                        jsxs('span', { className: 'bench-group', children: [run.active ? jsx('span', { className: 'bench-dot-live', 'aria-label': 'Live' }) : null, jsx('strong', { children: run.definition_title || run.definition_id })] }),
                        jsx(Badge, { variant: badge.variant, children: badge.label }),
                      ],
                    }),
                    jsx('div', { className: 'bench-muted bench-mono', children: run.run_id }),
                    jsx('div', { className: 'bench-muted', children: `${formatPassRate(run.headline_bp)} · ${run.slots?.passed ?? 0} pass / ${run.slots?.failed ?? 0} fail / ${run.slots?.planned ?? 0} planned` }),
                    jsx('div', { className: 'bench-muted', children: formatTimestamp(run.created_at) }),
                  ],
                }, run.run_id)
              }),
        ],
      }),

      selectedRun
        ? jsxs('div', {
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
                            jsxs(CardTitle, { children: [selectedRun.definition_title || selectedRun.definition_id, ' ', jsx(Badge, { variant: runStatusBadge(currentDetail?.status ?? selectedRun.status).variant, children: runStatusBadge(currentDetail?.status ?? selectedRun.status).label })] }),
                            jsx(CardDescription, { children: jsx('span', { className: 'bench-mono', children: `${selectedRun.run_id} · split ${selectedRun.split} · SSE ${streamStatus}` }) }),
                          ],
                        }),
                        jsxs('div', {
                          className: 'bench-group',
                          children: [
                            pinPreview.ok
                              ? jsx(Button, { size: 'sm', variant: 'outline', disabled: pinningBaseline, onClick: () => void onPinBaseline(pinPreview.payload), children: pinningBaseline ? 'Pinning…' : 'Pin as Baseline' })
                              : null,
                            jsx(Button, { size: 'sm', variant: 'secondary', disabled: merged.rows.filter((r) => r.trial_id).length === 0, onClick: () => void openActiveTabs(), children: merged.counts.active > 0 ? `Open Active Trials (${merged.counts.active})` : 'Open Trials in Tabs' }),
                            (currentDetail?.active ?? selectedRun.active)
                              ? jsx(Button, { size: 'sm', variant: 'destructive', disabled: cancelling, onClick: () => void cancelRun(), children: cancelling ? 'Cancelling…' : 'Cancel Run' })
                              : null,
                          ],
                        }),
                      ],
                    }),
                  }),
                  jsxs(CardContent, {
                    children: [
                      streamNote
                        ? jsxs('div', {
                            className: 'bench-banner bench-banner-warn',
                            style: { marginBottom: 10 },
                            children: [
                              jsx('span', { children: streamNote }),
                              activeRunIsLive && streamStatus !== 'live' && streamStatus !== 'connecting'
                                ? jsx(Button, { size: 'xs', variant: 'outline', onClick: () => setStreamNonce((n) => n + 1), children: 'Reconnect Stream' })
                                : null,
                            ],
                          })
                        : null,
                      currentDetail?.error ? jsx('div', { className: 'bench-banner bench-banner-error', style: { marginBottom: 10 }, children: currentDetail.error }) : null,
                      selectedRun.divergences?.length > 0
                        ? jsxs('div', { className: 'bench-banner bench-banner-warn', style: { marginBottom: 10 }, children: [jsx('strong', { children: `${selectedRun.divergences.length} divergence(s): ` }), selectedRun.divergences.map((d) => `${d.code}: ${d.detail}`).join(' · ')] })
                        : null,
                      jsxs(Grid, {
                        minWidth: 120,
                        children: [
                          jsx(Stat, { label: 'Active', value: merged.counts.active, tone: merged.counts.active > 0 ? 'good' : 'neutral' }),
                          jsx(Stat, { label: 'Passed', value: merged.counts.passed, tone: 'good' }),
                          jsx(Stat, { label: 'Failed', value: merged.counts.failed, tone: merged.counts.failed > 0 ? 'bad' : 'neutral' }),
                          jsx(Stat, { label: 'Not Evidence', value: merged.counts.not_evidence, tone: merged.counts.not_evidence > 0 ? 'warning' : 'neutral' }),
                          jsx(Stat, { label: 'Mean Score', value: formatPassRate(displayHeadlineBp), delta: formatTokens(merged.tokens.input, merged.tokens.output) }),
                        ],
                      }),
                    ],
                  }),
                ],
              }),

              jsx(FilterButtons, {
                value: slotFilter,
                onChange: setSlotFilter,
                options: [
                  ['all', `All (${merged.rows.length})`],
                  ['active', `Active (${merged.counts.active})`],
                  ['failed', `Failed (${merged.counts.failed})`],
                  ['passed', `Passed (${merged.counts.passed})`],
                  ['not_evidence', `Not Evidence (${merged.counts.not_evidence})`],
                ],
              }),

              jsx(Table, {
                columns: trialColumns,
                rows: visibleRows,
                rowKey: 'key',
                empty: 'No trial slots match this filter.',
                height: 440,
              }),

              inlineTarget ? jsx(InlineTrialInspector, { ctx, target: inlineTarget, onClose: () => setInlineTarget(null) }) : null,
            ],
          })
        : jsx(EmptyState, { title: 'Select a run', message: 'Pick a run on the left to inspect its trial matrix and live progress.' }),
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
  const [tab, setTab] = useState('scorecard')
  const [launcherOpen, setLauncherOpen] = useState(false)

  const [catalog, setCatalog] = useState({ node_did: '', definitions: [], profiles: [] })
  const [runs, setRuns] = useState([])
  const [loading, setLoading] = useState(false)
  const [updatedAt, setUpdatedAt] = useState(null)
  const [catalogError, setCatalogError] = useState('')
  const [runsError, setRunsError] = useState('')

  const [sourceFilter, setSourceFilter] = useState('all')
  const [splitFilter, setSplitFilter] = useState('validation')
  const [scorecardSearch, setScorecardSearch] = useState('')
  const [selectedCellKey, setSelectedCellKey] = useState(null)

  const [selectedDefId, setSelectedDefId] = useState('')
  const [selectedCaseId, setSelectedCaseId] = useState('')
  const [selectedRunId, setSelectedRunId] = useState('')
  const [runFilter, setRunFilter] = useState(null)
  const [launcherDraft, setLauncherDraft] = useState(emptyLauncherDraft)

  const baselinesQ = useQuery(ctx, BASELINES_SURFACE, LIST_BASELINES_TOOL, { pages: 'all', enabled: Boolean(nodeDid) })
  const saveBaseline = useWrite(ctx, BASELINES_SURFACE, UPSERT_BASELINE_TOOL)

  const catalogGen = useRef(0)
  const runsGen = useRef(0)
  const evalReady = hasEvalPort(ctx)

  const refreshCatalog = useCallback(async () => {
    const mine = ++catalogGen.current
    const currentNode = resolveDataNodeDid(ctx)
    if (!currentNode || !evalReady) { setCatalog({ node_did: currentNode, definitions: [], profiles: [] }); setCatalogError(''); return }
    try {
      const cat = await ctx.eval.catalog()
      if (mine !== catalogGen.current) return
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
          selectedProfileIds: kept.length > 0 ? kept : firstNonOauth ? [firstNonOauth] : [],
          selectedDefinitionId: prev.selectedDefinitionId || firstDef?.definition_id || '',
          selectedCaseId: prev.selectedCaseId || firstDef?.cases?.[0]?.case_id || '',
        }
      })
    } catch (err) {
      if (mine !== catalogGen.current) return
      setCatalog({ node_did: currentNode, definitions: [], profiles: [] })
      setCatalogError(`catalog: ${err?.message ?? err}`)
    }
  }, [ctx, evalReady])

  const refreshRuns = useCallback(async () => {
    const mine = ++runsGen.current
    const currentNode = resolveDataNodeDid(ctx)
    if (!currentNode || !evalReady) { setRuns([]); setRunsError(''); return }
    try {
      const res = await ctx.eval.listRuns()
      if (mine !== runsGen.current) return
      setRuns(res?.runs ?? [])
      setRunsError('')
      setUpdatedAt(new Date())
    } catch (err) {
      if (mine !== runsGen.current) return
      setRuns([])
      setRunsError(`runs: ${err?.message ?? err}`)
    }
  }, [ctx, evalReady])

  const refreshAll = useCallback(async () => {
    const currentNode = resolveDataNodeDid(ctx)
    if (!currentNode) { setCatalog({ node_did: '', definitions: [], profiles: [] }); setRuns([]); setCatalogError(''); setRunsError(''); setLoading(false); return }
    setLoading(true)
    try {
      await Promise.all([refreshCatalog(), refreshRuns()])
      baselinesQ.refresh?.()
      setUpdatedAt(new Date())
    } finally {
      setLoading(false)
    }
  }, [ctx, refreshCatalog, refreshRuns, baselinesQ.refresh])

  useEffect(() => {
    void refreshAll()
  }, [nodeDid, refreshAll])

  useEffect(() => {
    if (typeof ctx.onEvent !== 'function') return undefined
    return ctx.onEvent('shell-changed', () => {
      const dep = ctx.shell?.selectedDeployment?.()
      const nextDid = resolveDataNodeDid(ctx)
      const nextLabel = dep?.label ?? ''
      setNodeDid((prev) => {
        if (prev === nextDid) return prev
        catalogGen.current += 1
        runsGen.current += 1
        setNodeLabel(nextLabel)
        setCatalog({ node_did: nextDid, definitions: [], profiles: [] })
        setRuns([])
        setCatalogError('')
        setRunsError('')
        setSelectedDefId('')
        setSelectedCaseId('')
        setSelectedRunId('')
        setSelectedCellKey(null)
        setRunFilter(null)
        setLauncherDraft(emptyLauncherDraft())
        return nextDid
      })
    })
  }, [ctx])

  const nodeBaselines = baselinesQ.data?.results ?? []
  const scorecard = useMemo(
    () => buildScorecardModel({ nodeBaselines, liveRuns: runs, catalogDefinitions: catalog?.definitions ?? [], sourceFilter, splitFilter, search: scorecardSearch }),
    [nodeBaselines, runs, catalog, sourceFilter, splitFilter, scorecardSearch],
  )

  const handleLaunchedRuns = (optimisticItems) => {
    setLauncherOpen(false)
    if (optimisticItems.length > 0) {
      const ids = new Set(optimisticItems.map((r) => r.run_id))
      setRuns((prev) => [...optimisticItems, ...prev.filter((r) => !ids.has(r.run_id))])
      setSelectedRunId(optimisticItems[0].run_id)
    }
    setRunFilter(null)
    setTab('runs')
    void refreshRuns()
  }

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
    if (!built.ok) { toast.error(built.error); return }
    try {
      const receipt = await ctx.eval.launch(built.request)
      toast.success(`Started 1 trial of ${casePreview.case_id} (${receipt.run_id})`)
      handleLaunchedRuns([buildOptimisticRunItem(receipt, built.request, catalog?.definitions, catalog?.profiles)])
    } catch (err) {
      toast.error(String(err?.message ?? err))
    }
  }

  const handlePinBaseline = async (payload) => {
    try {
      await saveBaseline.write(payload)
      toast.success(`Pinned ${payload.model_label} (${formatPassRate(payload.pass_rate_bp)}) as BenchBaseline`)
      baselinesQ.refresh?.()
    } catch (err) {
      toast.error(String(err?.message ?? err))
    }
  }

  const openLauncherWithSuite = (suiteSlugOrId, profileId) => {
    const defs = catalog?.definitions ?? []
    const matched = defs.find((d) => d.definition_id === suiteSlugOrId) ?? defs.find((d) => normalizeSuiteCategory(d.definition_id, d.tags) === suiteSlugOrId)
    if (!matched) { toast.info(`Suite "${suiteSlugOrId}" is not installed on this node yet.`); return }
    setLauncherDraft((prev) => ({ ...prev, mode: 'full_suite', selectedDefinitionId: matched.definition_id, selectedProfileIds: profileId ? [profileId] : prev.selectedProfileIds }))
    setLauncherOpen(true)
  }

  const activeCount = runs.filter((r) => r.active || r.status === 'running').length
  const combinedError = [catalogError, runsError, baselinesQ.error].filter(Boolean).join(' · ')

  return jsx(Page, {
    title: 'Gents Bench',
    description: nodeDid ? `Connected node: ${nodeLabel || nodeDid}` : 'Connect a runtime node to browse eval suites, launch trials, and compare scorecards.',
    actions: jsxs('div', {
      className: 'bench-group',
      children: [
        activeCount > 0 ? jsx(Badge, { variant: 'brand', children: `${activeCount} active` }) : null,
        jsx(LastUpdated, { at: updatedAt ?? baselinesQ.updatedAt, loading: loading || baselinesQ.loading }),
        jsx(Button, { size: 'sm', variant: 'outline', disabled: !nodeDid || loading, onClick: () => void refreshAll(), children: 'Refresh' }),
        jsx(Button, { size: 'sm', variant: 'brand', disabled: !nodeDid || !evalReady, onClick: () => setLauncherOpen((prev) => !prev), children: launcherOpen ? 'Hide Launcher' : 'New Run' }),
      ],
    }),
    children: jsxs('div', {
      className: 'gents-bench',
      children: [
        !evalReady ? jsx('div', { className: 'bench-banner bench-banner-warn', children: 'This host has not attached ctx.eval (requires Page capability "eval"). Pinned BenchBaseline records remain viewable in Scorecard.' }) : null,
        combinedError ? jsx(ErrorState, { title: 'Some bench data failed to load', message: combinedError, onRetry: () => void refreshAll() }) : null,
        launcherOpen ? jsx(LauncherDrawer, { ctx, nodeDid, catalog, draft: launcherDraft, setDraft: setLauncherDraft, onClose: () => setLauncherOpen(false), onLaunched: handleLaunchedRuns }) : null,
        jsx(Separator, {}),
        jsx(Tabs, {
          value: tab,
          onChange: setTab,
          items: [
            {
              value: 'scorecard',
              label: 'Scorecard',
              content: jsx(ScorecardView, {
                scorecard,
                sourceFilter,
                setSourceFilter,
                splitFilter,
                setSplitFilter,
                search: scorecardSearch,
                setSearch: setScorecardSearch,
                selectedCellKey,
                onSelectCellKey: setSelectedCellKey,
                onFilterToRuns: (filter) => { setRunFilter(filter); if (filter.runIds?.length) setSelectedRunId(filter.runIds[0]); setTab('runs') },
                onOpenLauncherForSuite: openLauncherWithSuite,
                onOpenLauncher: () => setLauncherOpen(true),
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
                onSelectCase: (defId, caseId) => { setSelectedDefId(defId); setSelectedCaseId(caseId) },
                onQuickLaunchSingleCase: handleQuickLaunchSingleCase,
                onAddToLauncher: (defId, caseId) => { setLauncherDraft((prev) => ({ ...prev, mode: 'single_case', selectedDefinitionId: defId, selectedCaseId: caseId })); setLauncherOpen(true) },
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
                onRunsChanged: refreshRuns,
                onPinBaseline: handlePinBaseline,
                pinningBaseline: saveBaseline.pending,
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
      { id: 'nav', area: NAV_AREA, order: 55, data: { id: 'bench:nav', label: 'Bench', icon: 'list', to: { name: 'plugin', pluginId: 'bench' }, placement: 'footer', order: 55 } },
      { id: 'page', area: PLUGIN_PAGE_AREA, render: () => jsx(BenchPage, { ctx }) },
    ])
  },
}
