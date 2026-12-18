import assert from 'node:assert/strict'
import test from 'node:test'
import { bench } from './page_logic.mjs'

const {
  BASELINES_SURFACE,
  LIST_BASELINES_TOOL,
  UPSERT_BASELINE_TOOL,
  hasEvalPort,
  loadBaselinesFromNode,
  openActiveTrialTabsWithFallback,
  openTrialTabWithFallback,
  seedReferenceBaselines,
  supportsNativeTrialTabs,
  upsertBaselineOnNode,
} = bench

function makeDataCtx(callImpl, initialNode = 'did:key:node-a') {
  let node = initialNode
  return {
    ctx: {
      shell: { selectedDeployment: () => ({ nodeDid: node }) },
      data: { call: callImpl, supportsExpectedNode: true },
    },
    setNode(next) {
      node = next
    },
  }
}

test('hasEvalPort and supportsNativeTrialTabs detect host capabilities cleanly', () => {
  assert.equal(hasEvalPort({}), false)
  assert.equal(supportsNativeTrialTabs({}), false)
  const fullCtx = {
    eval: {
      catalog: async () => ({}),
      listRuns: async () => ({}),
      runDetail: async () => ({}),
      openTrialTab: async () => true,
    },
  }
  assert.equal(hasEvalPort(fullCtx), true)
  assert.equal(supportsNativeTrialTabs(fullCtx), true)
})

test('openTrialTabWithFallback opens native tab when supported and falls back inline otherwise', async () => {
  const opened = []
  const nativeCtx = {
    eval: {
      openTrialTab: async (target) => {
        opened.push(target)
        return true
      },
    },
  }
  let inlineTarget = null
  const target = { run_id: 'r1', trial_id: 't1', case_id: 'c1' }
  const res1 = await openTrialTabWithFallback(nativeCtx, target, (t) => {
    inlineTarget = t
  })
  assert.deepEqual(res1, { via: 'tab', opened: true })
  assert.deepEqual(opened, [target])
  assert.equal(inlineTarget, null)

  // Missing openTrialTab falls back inline
  const res2 = await openTrialTabWithFallback({ eval: {} }, target, (t) => {
    inlineTarget = t
  })
  assert.deepEqual(res2, { via: 'inline', opened: true })
  assert.deepEqual(inlineTarget, target)

  // Explicit false return also falls back inline
  inlineTarget = null
  const res3 = await openTrialTabWithFallback({ eval: { openTrialTab: async () => ({ opened: false }) } }, target, (t) => {
    inlineTarget = t
  })
  assert.deepEqual(res3, { via: 'inline', opened: true })
  assert.deepEqual(inlineTarget, target)
})

test('openActiveTrialTabsWithFallback uses openTrialTabs, then openTrialTab, then inline fallback', async () => {
  const targets = [
    { run_id: 'r1', trial_id: 't1', case_id: 'c1' },
    { run_id: 'r1', trial_id: 't2', case_id: 'c2' },
  ]

  // 1. Native batch tab opener
  let batchArg = null
  const r1 = await openActiveTrialTabsWithFallback(
    {
      eval: {
        openTrialTabs: async (list) => {
          batchArg = list
          return list.length
        },
      },
    },
    targets,
    () => {
      throw new Error('inline fallback should not run')
    },
  )
  assert.deepEqual(r1, { via: 'tabs', count: 2 })
  assert.equal(batchArg.length, 2)

  // 2. Sequential single-tab opener when openTrialTabs is absent
  const opened = []
  const r2 = await openActiveTrialTabsWithFallback(
    {
      eval: {
        openTrialTab: async (t) => {
          opened.push(t.trial_id)
          return true
        },
      },
    },
    targets,
    () => {
      throw new Error('inline fallback should not run')
    },
  )
  assert.deepEqual(r2, { via: 'tabs', count: 2 })
  assert.deepEqual(opened, ['t1', 't2'])

  // 3. Returning { opened: 0 } from openTrialTabs falls back inline without double-calling openTrialTab
  let singleCalled = false
  let zeroFallback = null
  const r2b = await openActiveTrialTabsWithFallback(
    {
      eval: {
        openTrialTabs: async () => ({ opened: 0 }),
        openTrialTab: async () => {
          singleCalled = true
          return true
        },
      },
    },
    targets,
    (t) => {
      zeroFallback = t
    },
  )
  assert.deepEqual(r2b, { via: 'inline', count: 1 })
  assert.equal(singleCalled, false)
  assert.deepEqual(zeroFallback, targets[0])

  // 4. Inline fallback opens the first trial when native tabs are unavailable
  let fallback = null
  const r3 = await openActiveTrialTabsWithFallback({ eval: {} }, targets, (t) => {
    fallback = t
  })
  assert.deepEqual(r3, { via: 'inline', count: 1 })
  assert.deepEqual(fallback, targets[0])
})

test('loadBaselinesFromNode paginates safely and aborts on stuck cursor or runtime switch', async () => {
  const calls = []
  const { ctx } = makeDataCtx(async (surface, tool, args, expectedNode) => {
    calls.push({ surface, tool, args, expectedNode })
    if (args.offset === 0) {
      return { kind: 'query', output: { results: [{ baseline_id: 'b1' }], next_offset: 1 } }
    }
    return { kind: 'query', output: { results: [{ baseline_id: 'b2' }] } }
  })
  const rows = await loadBaselinesFromNode(ctx, 'did:key:node-a')
  assert.deepEqual(rows, [{ baseline_id: 'b1' }, { baseline_id: 'b2' }])
  assert.equal(calls.length, 2)
  assert.equal(calls[0].surface, BASELINES_SURFACE)
  assert.equal(calls[0].tool, LIST_BASELINES_TOOL)
  assert.equal(calls[0].expectedNode, 'did:key:node-a')

  // Stuck cursor rejected
  const stuck = makeDataCtx(async () => ({ kind: 'query', output: { results: [], next_offset: 0 } }))
  await assert.rejects(loadBaselinesFromNode(stuck.ctx, 'did:key:node-a'), /pagination/)

  // Runtime switch rejected
  const switched = makeDataCtx(async () => {
    switched.setNode('did:key:node-b')
    return { kind: 'query', output: { results: [] } }
  })
  await assert.rejects(loadBaselinesFromNode(switched.ctx, 'did:key:node-a'), /runtime changed/)
})

test('upsertBaselineOnNode validates inputs, computes pass_rate_bp, and seeds baselines', async () => {
  const written = []
  const { ctx } = makeDataCtx(async (surface, tool, payload, expectedNode) => {
    assert.equal(surface, BASELINES_SURFACE)
    assert.equal(tool, UPSERT_BASELINE_TOOL)
    assert.equal(expectedNode, 'did:key:node-a')
    written.push(payload)
    return { kind: 'upsert', output: { baseline_id: payload.baseline_id } }
  })

  const { payload } = await upsertBaselineOnNode(
    ctx,
    {
      model_id: 'qwen4-35b-a3b-rl-s300',
      model_label: 'Qwen4 RL Step 300',
      model_family: 'Qwen',
      checkpoint: 'rl-step-300',
      suite_category: 'live_views',
      passed_trials: 2,
      total_trials: 3,
      cost_usd_micros: 0,
    },
    'did:key:node-a',
  )
  assert.equal(payload.suite_category, 'live-views')
  assert.equal(payload.pass_rate_bp, 6667)
  assert.equal(payload.baseline_id, 'baseline:qwen4-35b-a3b-rl-s300@rl-step-300:live-views')

  await assert.rejects(
    upsertBaselineOnNode(ctx, { model_id: 'm', suite_category: 'live-views', passed_trials: 5, total_trials: 3 }, 'did:key:node-a'),
    /Passed trials/,
  )
  await assert.rejects(
    upsertBaselineOnNode(ctx, { model_id: 'm', suite_category: 'live-views', passed_trials: 1, total_trials: 3, pass_rate_bp: 15000 }, 'did:key:node-a'),
    /pass_rate_bp/,
  )
  await assert.rejects(
    upsertBaselineOnNode(ctx, { model_id: 'm', suite_category: 'live-views', passed_trials: 1, total_trials: 3, input_tokens: -10 }, 'did:key:node-a'),
    /Input tokens/,
  )

  const seeded = await seedReferenceBaselines(ctx, 'did:key:node-a', [payload])
  assert.equal(seeded, 1)
  assert.equal(written.length, 2)
})
