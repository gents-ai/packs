import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { bench } from './page_logic.mjs'

const {
  BENCH_SUITES,
  REFERENCE_BASELINES,
  buildScorecardModel,
  classifyVerdictOutcome,
  filterCatalogDefinitions,
  filterTrialRows,
  formatCostUsd,
  formatExecutionClass,
  formatPassRate,
  formatTokens,
  heatmapTone,
  mergeRunSlots,
  normalizeStreamEvent,
  normalizeSuiteCategory,
  validateAndBuildLaunch,
} = bench

test('embedded REFERENCE_BASELINES stays identical to fixtures/reference_baselines.json', async () => {
  const raw = await readFile(new URL('../fixtures/reference_baselines.json', import.meta.url), 'utf8')
  const fixture = JSON.parse(raw)
  assert.deepEqual(REFERENCE_BASELINES, fixture.baselines)
  assert.deepEqual(
    BENCH_SUITES.map((s) => s.id),
    fixture.suites.map((s) => s.id),
  )
})

test('normalizeSuiteCategory resolves suite tags, snake_case ids, and custom suites', () => {
  assert.equal(normalizeSuiteCategory('composite_apps', []), 'composite-apps')
  assert.equal(normalizeSuiteCategory('gents/pack_release_lifecycle', []), 'pack-release-lifecycle')
  assert.equal(normalizeSuiteCategory('custom-id', ['val28', 'suite:access_matrix']), 'access-matrix')
  assert.equal(normalizeSuiteCategory('my_custom_suite', []), 'my-custom-suite')
  // Does not fold versioned custom suites into canonical columns via substring match
  assert.equal(normalizeSuiteCategory('live-views-v2', []), 'live-views-v2')
})

test('buildScorecardModel isolates checkpoints, skips non-completed runs, and separates splits', () => {
  const ckptBaselines = [
    {
      baseline_id: 'b1',
      model_id: 'qwen4-35b-a3b',
      model_label: 'Qwen4 step-100',
      model_family: 'Qwen',
      checkpoint: 'step-100',
      suite_id: 'live-views',
      suite_category: 'live-views',
      split: 'validation',
      pass_rate_bp: 3333,
      passed_trials: 1,
      total_trials: 3,
    },
    {
      baseline_id: 'b2',
      model_id: 'qwen4-35b-a3b',
      model_label: 'Qwen4 step-200',
      model_family: 'Qwen',
      checkpoint: 'step-200',
      suite_id: 'live-views',
      suite_category: 'live-views',
      split: 'validation',
      pass_rate_bp: 6667,
      passed_trials: 2,
      total_trials: 3,
    },
  ]
  const liveRuns = [
    {
      run_id: 'run-running',
      definition_id: 'live_views',
      split: 'validation',
      status: 'running',
      active: true,
      slots: { planned: 3, scored: 0, passed: 0, failed: 0 },
      cells: [{ cell_id: 'c1', label: 'Running', inference_profile_id: 'p1', model_name: 'running-model' }],
    },
    {
      run_id: 'run-train',
      definition_id: 'live_views',
      split: 'train',
      status: 'completed',
      active: false,
      slots: { planned: 3, scored: 3, passed: 3, failed: 0 },
      headline_bp: 10000,
      cells: [{ cell_id: 'c1', label: 'Train', inference_profile_id: 'p-train', model_name: 'train-model', headline_bp: 10000 }],
    },
    {
      run_id: 'run-multi',
      definition_id: 'live_views',
      split: 'validation',
      status: 'completed',
      active: false,
      slots: { planned: 6, scored: 6, passed: 4, failed: 2 },
      cells: [
        { cell_id: 'c1', label: 'Model A', inference_profile_id: 'pa', model_name: 'model-a', headline_bp: 6667 },
        { cell_id: 'c2', label: 'Model B', inference_profile_id: 'pb', model_name: 'model-b', headline_bp: 3333 },
      ],
    },
  ]

  const model = buildScorecardModel({
    nodeBaselines: ckptBaselines,
    liveRuns,
    referenceBaselines: [],
    splitFilter: 'validation',
  })
  // Both checkpoints of the same model_id stay distinct
  assert.equal(model.rows.filter((r) => r.modelId === 'qwen4-35b-a3b').length, 2)
  // Running and train runs are excluded from validation scorecard
  assert.equal(model.rows.find((r) => r.modelId === 'running-model'), undefined)
  assert.equal(model.rows.find((r) => r.modelId === 'train-model'), undefined)
  // Multi-cell completed run uses headline_bp without fabricating 0/1 trial counts
  const modelA = model.rows.find((r) => r.modelId === 'model-a')
  assert.equal(modelA.cells['live-views'].passRateBp, 6667)
  assert.equal(modelA.cells['live-views'].trialsKnown, false)

  // Runs of older comparability_version are not averaged with newer comparability_version
  const versioned = buildScorecardModel({
    referenceBaselines: [],
    liveRuns: [
      {
        run_id: 'old-v1',
        definition_id: 'live_views',
        comparability_version: 1,
        split: 'validation',
        status: 'completed',
        active: false,
        slots: { planned: 3, scored: 3, passed: 0, failed: 3 },
        headline_bp: 0,
        cells: [{ cell_id: 'c1', label: 'M', inference_profile_id: 'pm', model_name: 'model-v', headline_bp: 0 }],
      },
      {
        run_id: 'new-v2',
        definition_id: 'live_views',
        comparability_version: 2,
        split: 'validation',
        status: 'completed',
        active: false,
        slots: { planned: 3, scored: 3, passed: 3, failed: 0 },
        headline_bp: 10000,
        cells: [{ cell_id: 'c1', label: 'M', inference_profile_id: 'pm', model_name: 'model-v', headline_bp: 10000 }],
      },
    ],
  })
  const mv = versioned.rows.find((r) => r.modelId === 'model-v')
  assert.equal(mv.cells['live-views'].passRateBp, 10000)
  assert.deepEqual(mv.cells['live-views'].runIds, ['new-v2'])
})

test('buildScorecardModel merges reference baselines, node overrides, and live runs', () => {
  const nodeBaselines = [
    {
      baseline_id: 'node:qwen4-35b-a3b:composite-apps',
      model_id: 'qwen4-35b-a3b',
      model_label: 'Qwen4-35B-A3B',
      model_family: 'Qwen',
      checkpoint: 'base',
      suite_id: 'composite-apps',
      suite_category: 'composite-apps',
      split: 'validation',
      pass_rate_bp: 7500,
      passed_trials: 3,
      total_trials: 4,
      input_tokens: 180000,
      output_tokens: 20000,
      cost_usd_micros: 0,
      recorded_at: '2026-12-18T00:00:00Z',
    },
  ]
  const liveRuns = [
    {
      run_id: 'run-live-1',
      definition_id: 'access_matrix',
      definition_title: 'Access Matrix',
      comparability_version: 1,
      split: 'validation',
      created_at: '2026-12-18T12:00:00Z',
      status: 'completed',
      active: false,
      slots: { planned: 4, scored: 4, passed: 3, failed: 1, not_evidence: 0, open: 0, abandoned: 0, unknown: 0 },
      headline_bp: 7500,
      cells: [
        {
          cell_id: 'claude-oauth',
          label: 'Claude OAuth',
          inference_profile_id: 'prof-claude',
          model_name: 'claude-sonnet-4.6',
          headline_bp: 7500,
          input_tokens: 120000,
          output_tokens: 15000,
        },
      ],
      divergences: [],
    },
    {
      run_id: 'run-invalidated',
      definition_id: 'access_matrix',
      split: 'validation',
      created_at: '2026-12-18T11:00:00Z',
      status: 'invalidated',
      active: false,
      slots: { planned: 4, scored: 4, passed: 0, failed: 4, not_evidence: 0, open: 0, abandoned: 0, unknown: 0 },
      headline_bp: 0,
      cells: [{ cell_id: 'bad', label: 'Bad', inference_profile_id: 'prof-bad', model_name: 'bad-model', headline_bp: 0 }],
      divergences: [],
    },
  ]

  const model = buildScorecardModel({ nodeBaselines, liveRuns, catalogDefinitions: [] })
  assert.equal(model.suites.length, 8)

  // Invalidated run is excluded
  assert.equal(model.rows.find((r) => r.modelId === 'bad-model'), undefined)

  // Live run appears with LIVE source and runIds attached
  const liveRow = model.rows.find((r) => r.source === 'live')
  assert.ok(liveRow)
  assert.equal(liveRow.cells['access-matrix'].passRateBp, 7500)
  assert.deepEqual(liveRow.cells['access-matrix'].runIds, ['run-live-1'])

  // Node baseline overrides reference for qwen4-35b-a3b on composite-apps (from 25% -> 75%)
  const qwenRow = model.rows.find((r) => r.modelId === 'qwen4-35b-a3b')
  assert.equal(qwenRow.source, 'baseline')
  assert.equal(qwenRow.cells['composite-apps'].passRateBp, 7500)
  assert.equal(qwenRow.passedTrials, 10) // 8 + 2 uplift

  // Frontier reference gpt-6.3-astra stays 16/28 = 5714 bp (57.1%)
  const astraRow = model.rows.find((r) => r.modelId === 'gpt-6.3-astra')
  assert.equal(astraRow.overallBp, 5714)
  assert.equal(formatPassRate(astraRow.overallBp), '57.1%')

  // Filter live only
  const liveOnly = buildScorecardModel({ nodeBaselines, liveRuns, sourceFilter: 'live' })
  assert.equal(liveOnly.rows.length, 1)
  assert.equal(liveOnly.rows[0].source, 'live')
})

test('filterCatalogDefinitions filters by search, split, and execution class', () => {
  const definitions = [
    {
      definition_id: 'composite_apps',
      title: 'Composite Apps',
      tags: ['val28'],
      host_bash: false,
      case_count: 2,
      held_out_case_count: 1,
      execution_class: { kind: 'pooled' },
      cases: [
        {
          case_id: 'case-a',
          split: 'validation',
          execution_class: { kind: 'pooled' },
          stage_previews: [{ stage_id: 's1', preview: 'Build an app with DefraDB schema' }],
        },
        {
          case_id: 'case-b',
          split: 'train',
          execution_class: { kind: 'isolated' },
          stage_previews: [{ stage_id: 's1', preview: 'Migrate schema' }],
        },
      ],
    },
    {
      definition_id: 'cluster_sync',
      title: 'Cluster Sync',
      tags: ['p2p'],
      host_bash: false,
      case_count: 1,
      held_out_case_count: 0,
      execution_class: { kind: 'multi_node', nodes: 3 },
      cases: [
        {
          case_id: 'sync-3',
          split: 'validation',
          execution_class: { kind: 'multi_node', nodes: 3 },
          stage_previews: [{ stage_id: 's1', preview: 'Replicate across 3 peers' }],
        },
      ],
    },
  ]

  const multi = filterCatalogDefinitions(definitions, { executionClass: 'multi_node' })
  assert.equal(multi.length, 1)
  assert.equal(multi[0].definition_id, 'cluster_sync')

  const promptSearch = filterCatalogDefinitions(definitions, { search: 'DefraDB', split: 'validation' })
  assert.equal(promptSearch.length, 1)
  assert.deepEqual(
    promptSearch[0].filteredCases.map((c) => c.case_id),
    ['case-a'],
  )
})

test('validateAndBuildLaunch produces wire-exact requests and enforces safety checks', () => {
  const definitions = [
    {
      definition_id: 'live_views',
      host_bash: false,
      cases: [
        { case_id: 'c1', split: 'validation' },
        { case_id: 'c2', split: 'validation' },
        { case_id: 'c3', split: 'train' },
      ],
    },
    {
      definition_id: 'bash_suite',
      host_bash: true,
      cases: [{ case_id: 'b1', split: 'validation' }],
    },
  ]
  const profiles = [
    { profile_id: 'local-qwen', display_name: 'Local Qwen', model_name: 'qwen4', uses_node_oauth: false, oauth_accounts_ready: 0, enabled: true },
    { profile_id: 'claude-sub', display_name: 'Claude OAuth', model_name: 'claude-sonnet-4.6', uses_node_oauth: true, oauth_accounts_ready: 2, enabled: true },
    { profile_id: 'codex-empty', display_name: 'Codex OAuth', model_name: 'gpt-6.3-astra', uses_node_oauth: true, oauth_accounts_ready: 0, enabled: true },
    { profile_id: 'disabled-prof', display_name: 'Disabled', model_name: 'none', uses_node_oauth: false, oauth_accounts_ready: 0, enabled: false },
  ]

  // Single case with OAuth profile sets allow_node_oauth=true and allow_host_bash=false
  const single = validateAndBuildLaunch({
    mode: 'single_case',
    nodeDid: 'did:key:node1',
    definitions,
    profiles,
    selectedProfileIds: ['local-qwen', 'claude-sub'],
    selectedDefinitionId: 'live_views',
    selectedCaseId: 'c1',
    scope: 'pooled',
    trialsPerCase: 2,
    concurrency: 2,
    seedBase: 7,
  })
  assert.equal(single.ok, true)
  assert.equal(single.kind, 'single')
  assert.equal(single.usesNodeOauth, true)
  assert.deepEqual(single.request, {
    node_did: 'did:key:node1',
    definition_id: 'live_views',
    split: 'validation',
    case_ids: ['c1'],
    cells: [
      { cell_id: 'local-qwen', label: 'Local Qwen', inference_profile_id: 'local-qwen' },
      { cell_id: 'claude-sub', label: 'Claude OAuth', inference_profile_id: 'claude-sub' },
    ],
    scope: 'pooled',
    trials_per_case: 2,
    concurrency: 2,
    seed_base: 7,
    allow_node_oauth: true,
    allow_host_bash: false,
  })

  // Multi-suite batch launch
  const batch = validateAndBuildLaunch({
    mode: 'batch',
    nodeDid: 'did:key:node1',
    definitions,
    profiles,
    selectedProfileIds: ['local-qwen'],
    selectedSuiteIds: ['live_views'],
    split: 'validation',
    scope: 'auto',
    trialsPerCase: 1,
    concurrency: 1,
    seedBase: 0,
    batchId: 'batch-test',
  })
  assert.equal(batch.ok, true)
  assert.equal(batch.kind, 'batch')
  assert.equal(batch.request.batch_id, 'batch-test')
  assert.equal(batch.request.runs.length, 1)
  assert.equal(batch.request.runs[0].allow_node_oauth, false)
  assert.equal(batch.request.runs[0].allow_host_bash, false)

  // Refusals: host_bash, 0-ready oauth, disabled profile, multi-split selected cases, held_out, out-of-bounds trials/concurrency
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'bash_suite',
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['codex-empty'],
      selectedDefinitionId: 'live_views',
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['disabled-prof'],
      selectedDefinitionId: 'live_views',
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'selected_cases',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'live_views',
      selectedCaseIds: ['c1', 'c3'],
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'live_views',
      split: 'held_out',
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'live_views',
      trialsPerCase: 0,
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'live_views',
      concurrency: 99,
    }).ok,
    false,
  )
  // Full suite succeeds without case_ids
  const full = validateAndBuildLaunch({
    mode: 'full_suite',
    nodeDid: 'did:key:node1',
    definitions,
    profiles,
    selectedProfileIds: ['local-qwen'],
    selectedDefinitionId: 'live_views',
    split: 'validation',
    scope: 'isolated',
  })
  assert.equal(full.ok, true)
  assert.equal('case_ids' in full.request, false)
  assert.equal(full.request.scope, 'isolated')
  // Colliding profile ids still produce unique cell_ids
  const collided = validateAndBuildLaunch({
    mode: 'full_suite',
    nodeDid: 'did:key:node1',
    definitions,
    profiles: [
      { profile_id: 'a/b', model_name: 'm1', enabled: true, uses_node_oauth: false },
      { profile_id: 'a:b', model_name: 'm2', enabled: true, uses_node_oauth: false },
    ],
    selectedProfileIds: ['a/b', 'a:b'],
    selectedDefinitionId: 'live_views',
  })
  assert.equal(collided.ok, true)
  assert.notEqual(collided.request.cells[0].cell_id, collided.request.cells[1].cell_id)

  // Multi-node + pooled scope and mixed-topology batches are refused up front
  const multiNodeDefs = [
    ...definitions,
    {
      definition_id: 'cluster_sync',
      host_bash: false,
      execution_class: { kind: 'multi_node', nodes: 3 },
      cases: [{ case_id: 'm1', split: 'validation' }],
    },
  ]
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:node1',
      definitions: multiNodeDefs,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'cluster_sync',
      scope: 'pooled',
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'batch',
      nodeDid: 'did:key:node1',
      definitions: multiNodeDefs,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedSuiteIds: ['live_views', 'cluster_sync'],
      scope: 'auto',
    }).ok,
    false,
  )
})

test('classifyVerdictOutcome matches gents OutcomeKind taxonomy', () => {
  assert.equal(classifyVerdictOutcome('passed', null), 'pass')
  assert.equal(classifyVerdictOutcome('model_acceptance', null), 'fail')
  assert.equal(classifyVerdictOutcome('deadline', null), 'fail')
  assert.equal(classifyVerdictOutcome('tool', null), 'fail')
  assert.equal(classifyVerdictOutcome('runtime', null), 'fail')
  assert.equal(classifyVerdictOutcome('skipped_prerequisite', null), 'fail')
  assert.equal(classifyVerdictOutcome('provider', 'rejected'), 'fail')
  assert.equal(classifyVerdictOutcome('provider', 'unavailable'), 'not_evidence')
  assert.equal(classifyVerdictOutcome('provider', null), 'unknown')
  assert.equal(classifyVerdictOutcome('infrastructure', null), 'not_evidence')
  assert.equal(classifyVerdictOutcome('inconclusive', null), 'unknown')
  assert.equal(classifyVerdictOutcome('grader', null), 'unknown')
})

test('mergeRunSlots uses progress map trial_id key on retries and ignores stale progress on dead runs', () => {
  const detail = {
    run_id: 'run-retry',
    status: 'running',
    active: true,
    view: {
      report: {
        cells: [
          {
            cell_id: 'c1',
            label: 'M1',
            slots: [
              {
                case_id: 'case-x',
                trial_index: 0,
                class: 'not_evidence',
                attempts: 1,
                verdicts: [],
                latest: { trial_id: 'trial-attempt-1', attempt: 1, usage: {} },
              },
            ],
          },
        ],
      },
      trials: {},
    },
    progress: {
      slots: {
        'trial-attempt-2': {
          cell_id: 'c1',
          case_id: 'case-x',
          trial_index: 0,
          attempt: 2,
          stage_id: 'stage-1',
        },
      },
    },
  }
  const merged = mergeRunSlots(detail, { cells: [] })
  assert.equal(merged.rows.length, 1)
  assert.equal(merged.rows[0].attempt, 2)
  assert.equal(merged.rows[0].trial_id, 'trial-attempt-2')
  assert.equal(merged.rows[0].active, true)

  // Crashed / dead run (active: false) must not show stale progress slots as Active
  const dead = mergeRunSlots({ ...detail, status: 'failed', active: false }, { cells: [] })
  assert.equal(dead.counts.active, 0)
  assert.equal(dead.rows[0].active, false)
  assert.equal(dead.rows[0].trial_id, 'trial-attempt-1')
})

test('mergeRunSlots merges live progress and report slots and filters cleanly', () => {
  const detail = {
    run_id: 'run-1',
    node_did: 'did:key:n',
    status: 'running',
    active: true,
    view: {
      report: {
        cells: [
          {
            cell_id: 'cell-a',
            label: 'Qwen4',
            slots: [
              {
                case_id: 'case-pass',
                trial_index: 0,
                class: 'pass',
                attempts: 1,
                score_bp: 10000,
                verdicts: [{ kind: 'passed' }],
                latest: { trial_id: 't-pass', attempt: 1, usage: { input_tokens: 1000, output_tokens: 200 } },
              },
              {
                case_id: 'case-fail',
                trial_index: 0,
                class: 'fail',
                attempts: 1,
                score_bp: 0,
                verdicts: [{ kind: 'model_acceptance' }, { kind: 'passed' }],
                latest: { trial_id: 't-fail', attempt: 1, usage: { input_tokens: 1500, output_tokens: 300 } },
              },
              {
                case_id: 'case-active',
                trial_index: 0,
                class: 'planned',
                attempts: 1,
                score_bp: null,
                verdicts: [],
                latest: { trial_id: 't-active', attempt: 1, usage: {} },
              },
            ],
          },
        ],
      },
      trials: {},
    },
    progress: {
      slots: {
        't-active': {
          cell_id: 'cell-a',
          case_id: 'case-active',
          trial_index: 0,
          attempt: 1,
          stage_id: 'stage-2',
          live: {
            elapsed_secs: 42,
            model_turns: 4,
            tool_calls: 9,
            input_tokens: 2000,
            output_tokens: 500,
            last_tool: { tool_name: 'datastore_query' },
          },
        },
      },
    },
  }

  const merged = mergeRunSlots(detail, { cells: [{ cell_id: 'cell-a', model_name: 'Qwen4-35B' }] })
  assert.equal(merged.rows.length, 3)
  // Active row sorts first, then failed, then passed
  assert.deepEqual(
    merged.rows.map((r) => [r.case_id, r.status, r.active]),
    [
      ['case-active', 'running', true],
      ['case-fail', 'fail', false],
      ['case-pass', 'pass', false],
    ],
  )
  assert.equal(merged.rows[0].stage_id, 'stage-2')
  assert.equal(merged.rows[0].last_tool, 'datastore_query')
  assert.equal(merged.rows[1].unmet_count, 1)
  assert.deepEqual(merged.counts, {
    planned: 3,
    active: 1,
    passed: 1,
    failed: 1,
    not_evidence: 0,
    open: 0,
    other: 0,
  })
  assert.deepEqual(merged.tokens, { input: 4500, output: 1000 })
  assert.equal(filterTrialRows(merged.rows, 'active').length, 1)
  assert.equal(filterTrialRows(merged.rows, 'failed').length, 1)
  assert.equal(filterTrialRows(merged.rows, 'passed').length, 1)
})

test('normalizeStreamEvent handles SSE and desktop bridge EvalRunWatchEvent envelopes', () => {
  const snap = { run_id: 'r1', status: 'running', active: true }
  assert.equal(normalizeStreamEvent({ event: 'snapshot', data: snap }).type, 'snapshot')
  assert.equal(normalizeStreamEvent({ kind: 'snapshot', detail: snap }).detail.run_id, 'r1')
  assert.equal(normalizeStreamEvent({ kind: 'snapshot', value: snap }).detail.run_id, 'r1')
  assert.equal(normalizeStreamEvent(snap).type, 'snapshot')
  assert.equal(normalizeStreamEvent({ kind: 'complete' }).type, 'complete')
  assert.equal(normalizeStreamEvent({ event: 'complete', data: {} }).type, 'complete')
  const recon = normalizeStreamEvent({ kind: 'reconnecting', delay_ms: 2000 })
  assert.equal(recon.type, 'reconnecting')
  assert.match(recon.message, /2s/)
  assert.equal(normalizeStreamEvent({ kind: 'error', code: 'unauthorized', message: 'denied' }).message, 'denied')
  assert.equal(normalizeStreamEvent({ event: 'revoked', data: { reason: 'operator_authority_revoked' } }).message, 'operator_authority_revoked')

  assert.equal(formatExecutionClass({ kind: 'multi_node', nodes: 4 }).label, 'Multi-Node (4)')
  assert.equal(formatTokens(184000, 22500), '206.5k tok')
  assert.equal(formatCostUsd(690000), '$0.69')
  assert.equal(formatCostUsd(0), 'local')
  assert.equal(heatmapTone(7500), 'high')
  assert.equal(heatmapTone(5000), 'mid')
  assert.equal(heatmapTone(2500), 'low')
  assert.equal(heatmapTone(0), 'zero')
  assert.equal(heatmapTone(null), 'empty')
})
