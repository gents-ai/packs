import assert from 'node:assert/strict'
import test from 'node:test'
import { bench } from './page_logic.mjs'

const {
  BENCH_SUITES,
  MAX_CLUSTER_NODES,
  MAX_PLANNED_SLOTS_PER_BATCH,
  MAX_PLANNED_SLOTS_PER_RUN,
  buildBaselineFromRun,
  buildOptimisticRunItem,
  buildScorecardModel,
  cellDisplayBp,
  classifyVerdictOutcome,
  filterCatalogDefinitions,
  filterTrialRows,
  formatCostUsd,
  formatExecutionClass,
  formatPassRate,
  formatTokens,
  heatmapTone,
  liveReportHeadlineBp,
  mergeRunSlots,
  normalizeStreamEvent,
  normalizeSuiteCategory,
  parseStrictInt,
  validateAndBuildLaunch,
} = bench

test('canonical BENCH_SUITES covers the 8 val28 categories and normalizeSuiteCategory avoids loose substring folds', () => {
  assert.deepEqual(
    BENCH_SUITES.map((s) => s.id),
    [
      'composite-apps',
      'access-matrix',
      'org-lifecycle',
      'breaking-migration',
      'live-views',
      'operations-triage',
      'inherited-node-repair',
      'pack-release-lifecycle',
    ],
  )
  assert.equal(normalizeSuiteCategory('composite_apps', []), 'composite-apps')
  assert.equal(normalizeSuiteCategory('gents/pack_release_lifecycle', []), 'pack-release-lifecycle')
  assert.equal(normalizeSuiteCategory('custom-id', ['val28', 'suite:access_matrix']), 'access-matrix')
  assert.equal(normalizeSuiteCategory('live-views-v2', []), 'live-views-v2')
})

test('parseStrictInt rejects floats, scientific notation, and empty strings', () => {
  assert.equal(parseStrictInt('0'), 0)
  assert.equal(parseStrictInt('42'), 42)
  assert.equal(parseStrictInt('-7'), -7)
  assert.equal(parseStrictInt('2.9'), null)
  assert.equal(parseStrictInt('1e2'), null)
  assert.equal(parseStrictInt(''), null)
  assert.equal(parseStrictInt('abc'), null)
})

test('buildScorecardModel starts empty with no fabricated baselines and distinguishes pass rate from headline_bp', () => {
  const empty = buildScorecardModel({})
  assert.deepEqual(empty.rows, [])
  assert.equal(empty.suites.length, 8)
  assert.equal(empty.stats.topBp, null)

  // A 0/1 failed slot with 5000 bp partial credit MUST show 0.0% passRateBp and 5000 headlineBp separately!
  const partialCredit = buildScorecardModel({
    liveRuns: [
      {
        run_id: 'run-partial',
        definition_id: 'live_views',
        comparability_version: 1,
        split: 'validation',
        created_at: '2026-12-18T12:00:00Z',
        status: 'completed',
        active: false,
        slots: { planned: 1, scored: 1, passed: 0, failed: 1, not_evidence: 0, open: 0, abandoned: 0, unknown: 0 },
        headline_bp: 5000,
        cells: [{ cell_id: 'c1', label: 'Model X', inference_profile_id: 'px', model_name: 'model-x', headline_bp: 5000 }],
      },
    ],
  })
  assert.equal(partialCredit.rows.length, 1)
  const cell = partialCredit.rows[0].cells['live-views']
  assert.equal(cell.trialsKnown, true)
  assert.equal(cell.passRateBp, 0)
  assert.equal(cell.headlineBp, 5000)
  assert.equal(cellDisplayBp(cell), 0)
  assert.equal(partialCredit.rows[0].overallPassRateBp, 0)
  assert.equal(partialCredit.rows[0].overallHeadlineBp, 5000)
})

test('buildScorecardModel weights multi-run headline_bp by scored trials, propagates trialsKnown=false, isolates checkpoints and versions', () => {
  const nodeBaselines = [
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
      input_tokens: 10000,
      output_tokens: 2000,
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
      input_tokens: 11000,
      output_tokens: 2100,
    },
  ]
  const liveRuns = [
    // Running & train runs excluded from validation scorecard
    {
      run_id: 'run-running',
      definition_id: 'live_views',
      split: 'validation',
      status: 'running',
      active: true,
      slots: { planned: 3, scored: 0, passed: 0, failed: 0 },
      cells: [{ cell_id: 'c1', label: 'Running', inference_profile_id: 'pr', model_name: 'running-model' }],
    },
    {
      run_id: 'run-train',
      definition_id: 'live_views',
      split: 'train',
      status: 'completed',
      active: false,
      slots: { planned: 3, scored: 3, passed: 3, failed: 0 },
      headline_bp: 10000,
      cells: [{ cell_id: 'c1', label: 'Train', inference_profile_id: 'pt', model_name: 'train-model', headline_bp: 10000 }],
    },
    // Weighted multi-run: 1 trial @ 0bp + 3 trials @ 10000bp => 3/4 = 7500 bp weighted (not 5000 equal avg!)
    {
      run_id: 'run-w1',
      definition_id: 'access_matrix',
      comparability_version: 2,
      split: 'validation',
      status: 'completed',
      active: false,
      slots: { planned: 1, scored: 1, passed: 0, failed: 1 },
      headline_bp: 0,
      cells: [{ cell_id: 'c1', label: 'Weighted', inference_profile_id: 'pw', model_name: 'weighted-model', headline_bp: 0 }],
    },
    {
      run_id: 'run-w2',
      definition_id: 'access_matrix',
      comparability_version: 2,
      split: 'validation',
      status: 'completed',
      active: false,
      slots: { planned: 3, scored: 3, passed: 3, failed: 0 },
      headline_bp: 10000,
      cells: [{ cell_id: 'c1', label: 'Weighted', inference_profile_id: 'pw', model_name: 'weighted-model', headline_bp: 10000 }],
    },
    // Older comparability_version=1 excluded in favor of version=2
    {
      run_id: 'run-w-old',
      definition_id: 'access_matrix',
      comparability_version: 1,
      split: 'validation',
      status: 'completed',
      active: false,
      slots: { planned: 10, scored: 10, passed: 0, failed: 10 },
      headline_bp: 0,
      cells: [{ cell_id: 'c1', label: 'Weighted', inference_profile_id: 'pw', model_name: 'weighted-model', headline_bp: 0 }],
    },
    // Multi-cell completed run: trialsKnown MUST propagate as false to cell and row
    {
      run_id: 'run-multi',
      definition_id: 'live_views',
      comparability_version: 1,
      split: 'validation',
      status: 'completed',
      active: false,
      slots: { planned: 6, scored: 6, passed: 4, failed: 2 },
      cells: [
        { cell_id: 'ca', label: 'Model A', inference_profile_id: 'pa', model_name: 'model-a', headline_bp: 6667 },
        { cell_id: 'cb', label: 'Model B', inference_profile_id: 'pb', model_name: 'model-b', headline_bp: 3333 },
      ],
    },
  ]

  const model = buildScorecardModel({ nodeBaselines, liveRuns, splitFilter: 'validation' })
  assert.equal(model.rows.filter((r) => r.modelId === 'qwen4-35b-a3b').length, 2)
  assert.equal(model.rows.find((r) => r.modelId === 'running-model'), undefined)
  assert.equal(model.rows.find((r) => r.modelId === 'train-model'), undefined)

  const weighted = model.rows.find((r) => r.modelId === 'weighted-model')
  assert.equal(weighted.trialsKnown, true)
  assert.equal(weighted.cells['access-matrix'].passRateBp, 7500)
  assert.equal(weighted.cells['access-matrix'].headlineBp, 7500)
  assert.deepEqual(weighted.cells['access-matrix'].runIds, ['run-w1', 'run-w2'])

  const multi = model.rows.find((r) => r.modelId === 'model-a')
  assert.equal(multi.trialsKnown, false)
  assert.equal(multi.overallPassRateBp, null)
  assert.equal(multi.overallHeadlineBp, 6667)
  assert.equal(multi.cells['live-views'].trialsKnown, false)
  assert.equal(multi.cells['live-views'].passRateBp, null)
  assert.equal(multi.cells['live-views'].headlineBp, 6667)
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
        { case_id: 'case-a', split: 'validation', execution_class: { kind: 'pooled' }, stage_previews: [{ stage_id: 's1', preview: 'Build DefraDB schema' }] },
        { case_id: 'case-b', split: 'train', execution_class: { kind: 'isolated' }, stage_previews: [{ stage_id: 's1', preview: 'Migrate' }] },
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
      cases: [{ case_id: 'sync-3', split: 'validation', execution_class: { kind: 'multi_node', nodes: 3 }, stage_previews: [{ stage_id: 's1', preview: 'Replicate' }] }],
    },
  ]
  assert.equal(filterCatalogDefinitions(definitions, { executionClass: 'multi_node' }).length, 1)
  const searchRes = filterCatalogDefinitions(definitions, { search: 'DefraDB', split: 'validation' })
  assert.deepEqual(searchRes[0].filteredCases.map((c) => c.case_id), ['case-a'])
})

test('validateAndBuildLaunch enforces exact supervisor caps, isolated/pooled rules, and wire schema', () => {
  const definitions = [
    {
      definition_id: 'live_views',
      host_bash: false,
      execution_class: { kind: 'pooled' },
      cases: [
        { case_id: 'c-pooled', split: 'validation', execution_class: { kind: 'pooled' } },
        { case_id: 'c-iso', split: 'validation', execution_class: { kind: 'isolated' } },
        { case_id: 'c-train', split: 'train', execution_class: { kind: 'pooled' } },
      ],
    },
    {
      definition_id: 'bash_suite',
      host_bash: true,
      execution_class: { kind: 'isolated' },
      cases: [{ case_id: 'b1', split: 'validation', execution_class: { kind: 'isolated' } }],
    },
    {
      definition_id: 'cluster_3',
      host_bash: false,
      execution_class: { kind: 'multi_node', nodes: 3 },
      cases: [{ case_id: 'm1', split: 'validation', execution_class: { kind: 'multi_node', nodes: 3 } }],
    },
    {
      definition_id: 'cluster_oversized',
      host_bash: false,
      execution_class: { kind: 'multi_node', nodes: MAX_CLUSTER_NODES + 1 },
      cases: [{ case_id: 'm5', split: 'validation', execution_class: { kind: 'multi_node', nodes: MAX_CLUSTER_NODES + 1 } }],
    },
  ]
  const profiles = [
    { profile_id: 'local-qwen', display_name: 'Local Qwen', model_name: 'qwen4', uses_node_oauth: false, oauth_accounts_ready: 0, enabled: true },
    { profile_id: 'claude-sub', display_name: 'Claude OAuth', model_name: 'claude-sonnet-4.6', uses_node_oauth: true, oauth_accounts_ready: 2, enabled: true },
    { profile_id: 'codex-empty', display_name: 'Codex OAuth', model_name: 'gpt-6.3-astra', uses_node_oauth: true, oauth_accounts_ready: 0, enabled: true },
    { profile_id: 'disabled-prof', display_name: 'Disabled', model_name: 'none', uses_node_oauth: false, oauth_accounts_ready: 0, enabled: false },
  ]

  // Valid single case with pooled scope on pooled case
  const okSingle = validateAndBuildLaunch({
    mode: 'single_case',
    nodeDid: 'did:key:n1',
    definitions,
    profiles,
    selectedProfileIds: ['local-qwen', 'claude-sub'],
    selectedDefinitionId: 'live_views',
    selectedCaseId: 'c-pooled',
    scope: 'pooled',
    trialsPerCase: '2',
    concurrency: '2',
    seedBase: '7',
  })
  assert.equal(okSingle.ok, true)
  assert.equal(okSingle.usesNodeOauth, true)
  assert.equal(okSingle.plannedSlots, 4)
  assert.deepEqual(okSingle.request, {
    definition_id: 'live_views',
    split: 'validation',
    case_ids: ['c-pooled'],
    cells: [
      { cell_id: 'local-qwen', label: 'Local Qwen', inference_profile_id: 'local-qwen' },
      { cell_id: 'claude-sub', label: 'Claude OAuth', inference_profile_id: 'claude-sub' },
    ],
    scope: 'pooled',
    trials_per_case: 2,
    concurrency: 2,
    seed_base: 7,
  })

  // Refuses explicit scope=pooled when an isolated case is selected or inside the suite
  assert.equal(
    validateAndBuildLaunch({
      mode: 'single_case',
      nodeDid: 'did:key:n1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'live_views',
      selectedCaseId: 'c-iso',
      scope: 'pooled',
    }).ok,
    false,
  )
  assert.equal(
    validateAndBuildLaunch({
      mode: 'full_suite',
      nodeDid: 'did:key:n1',
      definitions,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedDefinitionId: 'live_views',
      split: 'validation',
      scope: 'pooled',
    }).ok,
    false,
  )

  // Refuses oversized cluster (>4 nodes), multi_node+pooled, mixed-topology batch, host_bash, fractional trials, >1024 per-run slots, >4096 batch slots
  for (const bad of [
    { mode: 'full_suite', selectedDefinitionId: 'cluster_oversized', scope: 'auto' },
    { mode: 'full_suite', selectedDefinitionId: 'cluster_3', scope: 'pooled' },
    { mode: 'batch', selectedSuiteIds: ['live_views', 'cluster_3'], scope: 'auto' },
    { mode: 'full_suite', selectedDefinitionId: 'bash_suite', scope: 'auto' },
    { mode: 'single_case', selectedDefinitionId: 'live_views', selectedCaseId: 'c-pooled', trialsPerCase: '2.9' },
    { mode: 'single_case', selectedDefinitionId: 'live_views', selectedCaseId: 'c-pooled', trialsPerCase: String(MAX_PLANNED_SLOTS_PER_RUN + 1) },
    { mode: 'full_suite', selectedDefinitionId: 'live_views', split: 'held_out' },
    { mode: 'full_suite', selectedDefinitionId: 'live_views', selectedProfileIds: ['codex-empty'] },
    { mode: 'full_suite', selectedDefinitionId: 'live_views', selectedProfileIds: ['disabled-prof'] },
  ]) {
    assert.equal(
      validateAndBuildLaunch({
        nodeDid: 'did:key:n1',
        definitions,
        profiles,
        selectedProfileIds: ['local-qwen'],
        ...bad,
      }).ok,
      false,
      JSON.stringify(bad),
    )
  }

  // Batch slot cap > 4096 rejected
  const manySuites = Array.from({ length: 5 }, (_, i) => ({
    definition_id: `s${i}`,
    host_bash: false,
    execution_class: { kind: 'pooled' },
    cases: [{ case_id: 'c1', split: 'validation', execution_class: { kind: 'pooled' } }],
  }))
  assert.equal(
    validateAndBuildLaunch({
      mode: 'batch',
      nodeDid: 'did:key:n1',
      definitions: manySuites,
      profiles,
      selectedProfileIds: ['local-qwen'],
      selectedSuiteIds: manySuites.map((s) => s.definition_id),
      trialsPerCase: Math.ceil(MAX_PLANNED_SLOTS_PER_BATCH / 5) + 1,
    }).ok,
    false,
  )
})

test('classifyVerdictOutcome matches OutcomeKind and mergeRunSlots handles retries, dead runs, and live report headline', () => {
  assert.equal(classifyVerdictOutcome('passed', null), 'pass')
  assert.equal(classifyVerdictOutcome('model_acceptance', null), 'fail')
  assert.equal(classifyVerdictOutcome('provider', 'rejected'), 'fail')
  assert.equal(classifyVerdictOutcome('provider', 'unavailable'), 'not_evidence')
  assert.equal(classifyVerdictOutcome('provider', null), 'unknown')
  assert.equal(classifyVerdictOutcome('infrastructure', null), 'not_evidence')

  const detail = {
    run_id: 'run-1',
    status: 'running',
    active: true,
    view: {
      report: {
        cells: [
          {
            cell_id: 'c1',
            label: 'M1',
            headline_bp: 5000,
            slots: [
              { case_id: 'case-pass', trial_index: 0, class: 'pass', attempts: 1, score_bp: 10000, verdicts: [{ kind: 'passed' }], latest: { trial_id: 't-pass', attempt: 1, usage: { input_tokens: 1000, output_tokens: 200 } } },
              { case_id: 'case-fail', trial_index: 0, class: 'fail', attempts: 1, score_bp: 0, verdicts: [{ kind: 'model_acceptance' }, { kind: 'passed' }], latest: { trial_id: 't-fail', attempt: 1, usage: { input_tokens: 1500, output_tokens: 300 } } },
              { case_id: 'case-retry', trial_index: 0, class: 'not_evidence', attempts: 1, verdicts: [], latest: { trial_id: 't-retry-a1', attempt: 1, usage: {} } },
            ],
          },
        ],
      },
      trials: {},
    },
    progress: {
      slots: {
        't-retry-a2': { cell_id: 'c1', case_id: 'case-retry', trial_index: 0, attempt: 2, stage_id: 'stage-2', live: { elapsed_secs: 30, model_turns: 3, tool_calls: 5, input_tokens: 2000, output_tokens: 400, last_tool: { tool_name: 'query' } } },
      },
    },
  }

  assert.equal(liveReportHeadlineBp(detail), 5000)
  const merged = mergeRunSlots(detail, { cells: [{ cell_id: 'c1', model_name: 'M1' }] })
  assert.deepEqual(merged.rows.map((r) => [r.case_id, r.status, r.trial_id]), [
    ['case-retry', 'running', 't-retry-a2'],
    ['case-fail', 'fail', 't-fail'],
    ['case-pass', 'pass', 't-pass'],
  ])
  assert.equal(merged.rows[1].unmet_count, 1)
  assert.equal(filterTrialRows(merged.rows, 'active').length, 1)

  // Crashed/dead run ignores stale progress slots
  const dead = mergeRunSlots({ ...detail, status: 'failed', active: false }, { cells: [] })
  assert.equal(dead.counts.active, 0)
  assert.equal(dead.rows.find((r) => r.case_id === 'case-retry').trial_id, 't-retry-a1')
})

test('buildBaselineFromRun creates provenance-backed baseline payload and buildOptimisticRunItem prepares immediate run row', () => {
  const run = {
    run_id: 'run-42',
    definition_id: 'live_views',
    comparability_version: 2,
    split: 'validation',
    created_at: '2026-12-18T12:00:00Z',
    status: 'completed',
    slots: { planned: 3, scored: 3, passed: 2, failed: 1 },
    cells: [{ cell_id: 'c1', label: 'Qwen4', inference_profile_id: 'p1', model_name: 'qwen4-35b-a3b', input_tokens: 50000, output_tokens: 8000 }],
  }
  const built = buildBaselineFromRun(run, null, ['suite:live-views'])
  assert.equal(built.ok, true)
  assert.equal(built.payload.baseline_id, 'run:run-42:c1')
  assert.equal(built.payload.pass_rate_bp, 6667)
  assert.match(built.payload.notes, /run-42/)

  assert.equal(buildBaselineFromRun({ ...run, status: 'running' }, null).ok, false)

  const opt = buildOptimisticRunItem(
    { run_id: 'run-new', definition_id: 'live_views', status: 'running', planned_slots: 2 },
    { split: 'validation', cells: [{ cell_id: 'c1', label: 'Qwen', inference_profile_id: 'p1' }] },
    [{ definition_id: 'live_views', title: 'Live Views', comparability_version: 3 }],
    [{ profile_id: 'p1', model_name: 'qwen4' }],
  )
  assert.equal(opt.run_id, 'run-new')
  assert.equal(opt.active, true)
  assert.equal(opt.slots.planned, 2)
  assert.equal(opt.cells[0].model_name, 'qwen4')
})

test('normalizeStreamEvent and formatting helpers cover bridge watch events cleanly', () => {
  const snap = { run_id: 'r1', status: 'running', active: true }
  assert.equal(normalizeStreamEvent({ kind: 'snapshot', detail: snap }).detail.run_id, 'r1')
  assert.equal(normalizeStreamEvent({ kind: 'complete' }).type, 'complete')
  assert.match(normalizeStreamEvent({ kind: 'reconnecting', delay_ms: 2000 }).message, /2s/)
  assert.equal(normalizeStreamEvent({ kind: 'error', code: 'unauthorized', message: 'denied' }).message, 'denied (unauthorized)')
  assert.equal(formatExecutionClass({ kind: 'multi_node', nodes: 4 }).label, 'Multi-Node (4)')
  assert.equal(formatPassRate(5714), '57.1%')
  assert.equal(formatTokens(184000, 22500), '206.5k tok')
  assert.equal(formatCostUsd(690000), '$0.69')
  assert.equal(formatCostUsd(0), 'local')
  assert.equal(heatmapTone(7500), 'high')
  assert.equal(heatmapTone(null), 'empty')
})

test('catalog groups overlap by tag, but the sheet lists each visible definition/case once', () => {
  const defs = [
    { definition_id: 'team_a', tags: ['suite:workflows', 'access', 'access', 'smoke'], cases: [
      { case_id: 'review', split: 'train', execution_class: { kind: 'multi_node', nodes: 3 }, stage_count: 2, acceptance_check_count: 10, development_check_count: 0 },
      { case_id: 'private', split: 'held_out' },
    ] },
    { definition_id: 'team_b', tags: ['suite:workflows', 'smoke'], cases: [
      { case_id: 'review', split: 'validation', execution_class: { kind: 'pooled' }, stage_count: 1, acceptance_check_count: 0, development_check_count: 2 },
    ] },
  ]
  const visible = filterCatalogDefinitions(defs)
  const groups = (by) => bench.groupCatalog(visible, by).map((g) => [g.label, g.count])
  assert.deepEqual(groups('suite'), [['Workflows', 2]])
  assert.deepEqual(groups('tag'), [['access', 1], ['smoke', 2]])
  assert.deepEqual(groups('split'), [['Train', 1], ['Validation', 1]])
  assert.deepEqual(groups('class'), [['Multi-Node', 1], ['Pooled', 1]])
  const rows = bench.catalogRows(visible)
  assert.deepEqual(rows.map((r) => [r.name, r.tags, r.stages, r.checks]), [
    ['review', 'access, smoke', 2, 10], ['review', 'smoke', 1, 2],
  ])
  assert.notEqual(rows[0].key, rows[1].key)
  assert.equal(bench.catalogRows(filterCatalogDefinitions(defs, { search: 'private' })).length, 0)
  const sorted = bench.orderedRows(rows, { key: 'checks', desc: false })
  assert.equal(sorted[0].def.definition_id, 'team_b')
  assert.equal(sorted[0].preview, defs[1].cases[0])
  assert.equal(rows[0].def.definition_id, 'team_a')
})

test('an unknown check count is distinct from zero and sorts last in either direction', () => {
  const rows = bench.catalogRows(filterCatalogDefinitions([{ definition_id: 'suite', cases: [
    { case_id: 'unknown', acceptance_check_count: 1 },
    { case_id: 'zero', acceptance_check_count: 0, development_check_count: 0 },
    { case_id: 'one', acceptance_check_count: 1, development_check_count: 0 },
  ] }]))
  const counts = (desc) => bench.orderedRows(rows, { key: 'checks', desc }).map((r) => r.checks)
  assert.deepEqual(counts(false), [0, 1, null])
  assert.deepEqual(counts(true), [1, 0, null])
})

test('compact runs preserve full search terms and separate outcomes from scored trial counts', () => {
  const run = { run_id: 'run-9', definition_id: 'access-matrix', definition_title: 'Access matrix: long label',
    cells: [{ inference_profile_id: 'p', model_name: 'raw-model' }], status: 'completed' }
  const options = { query: 'long run-9 raw-model friendly', profileNames: new Map([['p', 'Friendly name']]) }
  assert.deepEqual(bench.browseRuns([run], options).history, [run])
  const slots = { planned: 4, passed: 0, failed: 2, not_evidence: 1 }
  assert.equal(bench.runPassed(slots), '0 / 2')
  assert.equal(bench.runPassed({ passed: 0, failed: 0 }), '—')
  assert.deepEqual(bench.getRunProgress(slots), { planned: 4, recorded: 3 })
})
