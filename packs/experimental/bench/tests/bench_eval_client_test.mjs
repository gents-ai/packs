import assert from 'node:assert/strict'
import test from 'node:test'
import { bench } from './page_logic.mjs'

const {
  hasEvalPort,
  openActiveTrialTabsWithFallback,
  openTrialTabWithFallback,
  resolveDataNodeDid,
  subscribeRunStream,
  supportsNativeTrialTabs,
} = bench

function fullEvalStub(over = {}) {
  return {
    catalog: async () => ({ node_did: 'n', definitions: [], profiles: [] }),
    caseDetail: async () => ({}),
    launch: async () => ({}),
    launchBatch: async () => ({}),
    cancel: async () => ({}),
    listRuns: async () => ({ node_did: 'n', runs: [] }),
    runDetail: async () => ({}),
    streamRun: async () => () => {},
    trialDetail: async () => ({}),
    ...over,
  }
}

test('hasEvalPort allows polling without streamRun; eval and data pins precede shell selection', () => {
  assert.equal(hasEvalPort({}), false)
  assert.equal(hasEvalPort({ eval: fullEvalStub() }), true)
  for (const missing of ['catalog', 'caseDetail', 'launch', 'launchBatch', 'cancel', 'listRuns', 'runDetail', 'trialDetail']) {
    const partial = fullEvalStub()
    delete partial[missing]
    assert.equal(hasEvalPort({ eval: partial }), false, `should require ${missing}`)
  }
  assert.equal(hasEvalPort({ eval: fullEvalStub({ streamRun: undefined }) }), true)
  assert.equal(resolveDataNodeDid({ eval: { nodeDid: '' }, data: { nodeDid: 'stale' } }), '')
  assert.equal(supportsNativeTrialTabs({ eval: fullEvalStub() }), false)
  assert.equal(supportsNativeTrialTabs({ eval: fullEvalStub({ openTrialTab: async () => true }) }), true)

  assert.equal(
    resolveDataNodeDid({
      eval: { nodeDid: 'did:key:eval-pinned' },
      data: { nodeDid: 'did:key:data-pinned' },
      shell: { selectedDeployment: () => ({ nodeDid: 'did:key:selected' }) },
    }),
    'did:key:eval-pinned',
  )
  assert.equal(
    resolveDataNodeDid({
      data: { nodeDid: 'did:key:pinned' },
      shell: { selectedDeployment: () => ({ nodeDid: 'did:key:selected' }) },
    }),
    'did:key:pinned',
  )
  assert.equal(
    resolveDataNodeDid({
      data: {},
      shell: { selectedDeployment: () => ({ nodeDid: 'did:key:selected' }) },
    }),
    'did:key:selected',
  )
})

test('subscribeRunStream calls resolved stop immediately if a terminal event arrives before streamRun resolves', async () => {
  let resolveStream
  let stopCalls = 0
  let terminalCalls = 0
  const snapshots = []
  const evalApi = {
    streamRun(_runId, listener) {
      // Emit a terminal snapshot BEFORE the streamRun promise resolves
      listener({ kind: 'snapshot', detail: { run_id: 'r1', status: 'completed', active: false } })
      return new Promise((resolve) => {
        resolveStream = () => resolve(() => { stopCalls += 1 })
      })
    },
  }

  const dispose = subscribeRunStream(evalApi, 'r1', {
    onSnapshot: (s) => snapshots.push(s),
    onTerminal: () => { terminalCalls += 1 },
  })
  assert.equal(snapshots.length, 1)
  assert.equal(terminalCalls, 1)
  assert.equal(stopCalls, 0)

  resolveStream()
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(stopCalls, 1)
  dispose()
})

test('subscribeRunStream calls resolved stop immediately if unmounted before streamRun resolves', async () => {
  let resolveStream
  let stopCalls = 0
  let listenerRef
  const snapshots = []
  const evalApi = {
    streamRun(_runId, listener) {
      listenerRef = listener
      return new Promise((resolve) => {
        resolveStream = () => resolve(() => { stopCalls += 1 })
      })
    },
  }

  const dispose = subscribeRunStream(evalApi, 'r1', {
    onSnapshot: (s) => snapshots.push(s),
  })
  // Dispose/unmount BEFORE streamRun resolves
  dispose()
  listenerRef({ kind: 'snapshot', detail: { run_id: 'r1', status: 'running', active: true } })
  assert.equal(snapshots.length, 0)

  resolveStream()
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(stopCalls, 1)
})

test('openTrialTabWithFallback and openActiveTrialTabsWithFallback align with UxEvalOpenTrialTabRequest and { opened } return', async () => {
  const opened = []
  const target = { runId: 'r1', trialId: 't1', caseId: 'c1', definitionId: 'live_views', cellId: 'cell-1' }
  const r1 = await openTrialTabWithFallback(
    { eval: { openTrialTab: async (t) => { opened.push(t) } } },
    target,
    () => { throw new Error('fallback should not run') },
  )
  assert.deepEqual(r1, { via: 'tab', opened: true, error: '' })
  assert.deepEqual(opened, [target])
  assert.equal('title' in target, false)

  let inlineTarget = null
  const r2 = await openTrialTabWithFallback({ eval: {} }, target, (t) => { inlineTarget = t })
  assert.deepEqual(r2, { via: 'inline', opened: true, error: '' })
  assert.deepEqual(inlineTarget, target)

  const targets = [target, { runId: 'r1', trialId: 't2', caseId: 'c2' }]
  let batchReceived = null
  const b1 = await openActiveTrialTabsWithFallback(
    { eval: { openTrialTabs: async (list) => { batchReceived = list; return { opened: 2 } } } },
    targets,
  )
  assert.deepEqual(b1, { via: 'tabs', count: 2, error: '' })
  assert.equal(batchReceived.length, 2)

  // Returning { opened: 0 } falls back inline without double-calling openTrialTab
  let singleCalled = false
  let fallback = null
  const b2 = await openActiveTrialTabsWithFallback(
    { eval: { openTrialTabs: async () => ({ opened: 0 }), openTrialTab: async () => { singleCalled = true } } },
    targets,
    (t) => { fallback = t },
  )
  assert.equal(b2.via, 'inline')
  assert.equal(b2.count, 1)
  assert.match(b2.error, /tab cap/)
  assert.equal(singleCalled, false)
  assert.deepEqual(fallback, targets[0])

  // Rejecting openTrialTabs surfaces error and falls back inline
  let errFallback = null
  const b3 = await openActiveTrialTabsWithFallback(
    { eval: { openTrialTabs: async () => { throw new Error('requires user gesture') } } },
    targets,
    (t) => { errFallback = t },
  )
  assert.deepEqual(b3, { via: 'inline', count: 1, error: 'requires user gesture' })
  assert.deepEqual(errFallback, targets[0])
})

test('trial lookup needs a session and node and does not borrow the node of a different session', () => {
  assert.equal(bench.sessionAddress(null, { trial_id: 'not-a-session' }, 'current'), null)
  assert.equal(bench.sessionAddress({ session_id: 'a' }, null, ''), null)
  const other = { session_id: 'b', trial_node_did: 'different' }
  assert.deepEqual(bench.sessionAddress({ session_id: 'a' }, other, 'current'), { session_id: 'a', node_did: 'current' })
  assert.deepEqual(bench.sessionAddress({ trial: other }, null, 'current'), { session_id: 'b', node_did: 'different' })
  assert.deepEqual(bench.sessionEvents([{ role: 'assistant', blocks: [{ type: 'thinking', text: 'private' }] }]), [])
})

test('an interrupted stream reports the structured failure once and stops accepting snapshots', async () => {
  const calls = []
  const api = { streamRun: async (_, listener) => {
    listener({ kind: 'snapshot', detail: { run_id: 'elsewhere' } })
    listener({ kind: 'error', error: { detail: 'Disconnected', code: 503 } })
    listener({ kind: 'snapshot', detail: { run_id: 'selected' } })
    return () => calls.push('stopped')
  } }
  const stop = subscribeRunStream(api, 'selected', {
    onSnapshot: () => calls.push('unexpected snapshot'),
    onStatus: (state, message) => { if (state === 'error') calls.push(message) },
    onFallbackLoad: (kind) => calls.push(kind),
  })
  await Promise.resolve()
  stop()
  assert.deepEqual(calls, ['Disconnected (503)', 'snapshot', 'stopped'])
})
