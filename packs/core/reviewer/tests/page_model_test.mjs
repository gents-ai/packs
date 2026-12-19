import assert from 'node:assert/strict'
import test from 'node:test'
import { page } from './page_logic.mjs'
const {
  STAGES, actionCommand, availableActions, board, buildCommand, coverage, draftFor, editPayload, events,
  lane, parseJson, points, comments, reviewRequest, runPasses, severity, stats, usage,
} = page

const NOW = new Date('2026-12-01T10:00:00.000Z')
const target = (over = {}) => ({ target_id: 'acme/api#7', repo: 'acme/api', stage: 'idle', needs_you: '', hold: false, skip_until_sha: '', failed_sha: '', ...over })
const draft = (over = {}) => ({ draft_id: 'd1', target_id: 'acme/api#7', status: 'draft', body: 'Body', findings: '[]', created_at: '2026-12-01', ...over })

for (const [stage, expected] of [
  ['queued', 'to_review'], ['waiting', 'to_review'], ['idle', 'to_review'], ['', 'to_review'],
  ['reviewing', 'reviewing'], ['reading', 'reviewed'], ['reviewed', 'reviewed'], ['skipped', 'reviewed'],
  ['closed', 'reviewed'], ['cancelled', 'reviewed'], ['done', 'reviewed'], ['failed', 'needs_you'], ['held', 'needs_you'],
]) {
  test(`lane for stage ${stage || '(empty)'} is ${expected}`, () => assert.equal(lane(target({ stage })), expected))
}

test('needs_you text, an open draft or a hold put a target in Needs you', () => {
  assert.equal(lane(target({ stage: 'reviewed', needs_you: 'post the draft' })), 'needs_you')
  for (const status of ['draft', 'approved', 'failed']) assert.equal(lane(target({ stage: 'reviewed' }), draft({ status })), 'needs_you')
  assert.equal(lane(target({ stage: 'reviewed' }), draft({ status: 'posted' })), 'reviewed')
  assert.equal(lane(target({ hold: true })), 'needs_you')
})

test('board groups every target into one lane', () => {
  const lanes = board([target({ target_id: 'a#1', stage: 'queued' }), target({ target_id: 'a#2', stage: 'reviewing' }), target({ target_id: 'a#3', stage: 'failed' })], [])
  assert.deepEqual(Object.fromEntries(Object.entries(lanes).map(([k, v]) => [k, v.map((t) => t.target_id)])), { local: [], to_review: ['a#1'], reviewing: ['a#2'], reviewed: [], needs_you: ['a#3'] })
})

test('draftFor prefers the named draft, else the newest', () => {
  const drafts = [draft({ draft_id: 'old', created_at: '1' }), draft({ draft_id: 'new', created_at: '2' })]
  assert.equal(draftFor(target(), drafts).draft_id, 'new')
  assert.equal(draftFor(target({ draft_id: 'old' }), drafts).draft_id, 'old')
  assert.equal(draftFor(target({ target_id: 'x#1' }), drafts), null)
})

test('actions for an idle target without a draft', () => {
  assert.deepEqual(availableActions(target()), ['rereview', 'hold', 'skip'])
})

test('post, edit and discard only for open drafts', () => {
  for (const status of ['draft', 'approved', 'failed']) assert.ok(availableActions(target(), draft({ status })).includes('post'))
  for (const status of ['posted', 'discarded', 'stale']) {
    const a = availableActions(target(), draft({ status }))
    assert.ok(!a.includes('post') && !a.includes('edit') && !a.includes('discard'))
  }
})

test('hold and release follow target.hold', () => {
  assert.ok(availableActions(target({ hold: true })).includes('release'))
  assert.ok(!availableActions(target({ hold: true })).includes('hold'))
})

test('unskip only when skipped until a push', () => {
  assert.ok(availableActions(target({ skip_until_sha: 'abc' })).includes('unskip'))
  assert.ok(!availableActions(target({ skip_until_sha: 'abc' })).includes('skip'))
})

test('cancel only while reviewing, and no re-review then', () => {
  const a = availableActions(target({ stage: 'reviewing' }))
  assert.ok(a.includes('cancel') && !a.includes('rereview'))
  assert.ok(!availableActions(target()).includes('cancel'))
})

test('retry only when a failed head is set', () => {
  assert.ok(availableActions(target({ failed_sha: 'f'.repeat(40) })).includes('retry'))
  assert.ok(!availableActions(target()).includes('retry'))
})

test('buildCommand fills every ReviewCommand field', () => {
  const c = buildCommand('sync', {}, NOW)
  assert.deepEqual(c, { command_id: `sync::${NOW.getTime()}`, chain_id: `sync::${NOW.getTime()}`, action: 'sync', target_id: '', draft_id: '', origin: 'page', requested_at: NOW.toISOString(), payload: '' })
})

for (const [action, t, d, extra, draftId, payload] of [
  ['post', target(), draft(), {}, 'd1', ''],
  ['discard', target(), draft(), {}, 'd1', ''],
  ['rereview', target(), null, {}, '', ''],
  ['hold', target(), null, { reason: 'later' }, '', '{"reason":"later"}'],
  ['release', target({ hold: true }), null, {}, '', ''],
  ['skip', target(), null, {}, '', ''],
  ['unskip', target({ skip_until_sha: 'x' }), null, {}, '', ''],
  ['cancel', target({ stage: 'reviewing' }), null, {}, '', ''],
  ['retry', target({ failed_sha: 'x' }), null, {}, '', ''],
  ['edit', target(), draft(), { payload: { body: 'b', comments: [], removed: [] } }, 'd1', '{"body":"b","comments":[],"removed":[]}'],
]) {
  test(`command for ${action}`, () => {
    const c = actionCommand(action, t, d, extra, NOW)
    assert.equal(c.command_id, `${action}:acme/api#7:${NOW.getTime()}`)
    assert.equal(c.chain_id, c.command_id)
    assert.equal(c.action, action)
    assert.equal(c.target_id, 'acme/api#7')
    assert.equal(c.draft_id, draftId)
    assert.equal(c.origin, 'page')
    assert.equal(c.requested_at, NOW.toISOString())
    assert.equal(c.payload, payload)
  })
}

test('an action the state does not allow builds no command', () => {
  assert.equal(actionCommand('post', target(), null, {}, NOW), null)
  assert.equal(actionCommand('cancel', target(), null, {}, NOW), null)
  assert.equal(actionCommand('release', target(), null, {}, NOW), null)
})

test('hold reason is clipped to 200 characters', () => {
  assert.equal(JSON.parse(actionCommand('hold', target(), null, { reason: 'x'.repeat(300) }, NOW).payload).reason.length, 200)
})

test('editPayload sends changed comment bodies and removed fingerprints only', () => {
  const d = draft({ findings: JSON.stringify([{ fingerprint: 'a', body: 'one' }, { fingerprint: 'b', body: 'two' }, { fingerprint: 'c', body: 'three' }]) })
  assert.deepEqual(editPayload(d, { body: 'New', comments: { a: 'one', b: 'TWO', c: 'gone anyway' }, removed: ['c', 'c'] }), {
    body: 'New', comments: [{ fingerprint: 'b', body: 'TWO' }], removed: ['c'],
  })
  assert.deepEqual(editPayload(d, {}), { body: 'Body', comments: [], removed: [] })
})

test('editPayload survives malformed findings', () => {
  assert.deepEqual(editPayload(draft({ findings: '{oops' }), { body: 'x', comments: { a: 'y' } }), { body: 'x', comments: [], removed: [] })
})

const SHA_A = 'a'.repeat(40)
const SHA_B = 'b'.repeat(40)
test('review request without commits', () => {
  const r = reviewRequest({ repo: 'Acme/API', number: '12' }, ['acme/api'], NOW)
  assert.ok(r.ok)
  assert.equal(r.command.action, 'review')
  assert.equal(r.command.target_id, 'acme/api#12')
  assert.equal(r.command.payload, '{}')
  assert.equal(r.command.origin, 'page')
})

test('review request at a commit carries both SHAs', () => {
  const r = reviewRequest({ repo: 'acme/api', number: 3, head_sha: SHA_A.toUpperCase(), base_sha: SHA_B }, ['acme/api'], NOW)
  assert.deepEqual(JSON.parse(r.command.payload), { head_sha: SHA_A, base_sha: SHA_B })
})

test('review request refusals', () => {
  const allow = ['acme/api']
  assert.match(reviewRequest({ repo: 'other/x', number: 1 }, allow).error, /allowlist/)
  assert.match(reviewRequest({ repo: '', number: 1 }, allow).error, /Choose/)
  for (const number of ['0', '-1', '1.5', 'abc', '']) assert.match(reviewRequest({ repo: 'acme/api', number }, allow).error, /positive/)
  assert.match(reviewRequest({ repo: 'acme/api', number: 1, head_sha: SHA_A }, allow).error, /both/)
  assert.match(reviewRequest({ repo: 'acme/api', number: 1, base_sha: SHA_B }, allow).error, /both/)
  assert.match(reviewRequest({ repo: 'acme/api', number: 1, head_sha: 'abc', base_sha: SHA_B }, allow).error, /40/)
  assert.match(reviewRequest({ repo: 'acme/api', number: 1, head_sha: SHA_A, base_sha: 'g'.repeat(40) }, allow).error, /40/)
})

test('severity of a point', () => {
  assert.equal(severity({ inline: true, blocking: true }), 'blocker')
  assert.equal(severity({ inline: true, blocking: false }), 'issue')
  assert.equal(severity({ inline: false, blocking: true }), 'also-noticed')
})

test('malformed JSON fields never throw', () => {
  const bad = { points: '{x', findings: 'null', coverage: '[1,2]', stats: 'nope' }
  assert.deepEqual(points(bad), [])
  assert.deepEqual(comments(bad), [])
  assert.deepEqual(coverage(bad).slices, [])
  assert.equal(coverage(bad).complete, false)
  assert.deepEqual(points({ points: '[1, null, {"title":"t"}]' }), [{ title: 't' }])
  assert.deepEqual(coverage({ coverage: '{"slices":[null,{"name":"s0","paths":"x","passes":{}}],"limitations":[{"a":1}]}' }), {
    complete: false, mode: '', slices: [{ name: 's0', paths: [], changed: 0, risk: 0, reasons: [], passes: [] }], beyond: [], skipped: [], rule_files: [], limitations: ['{"a":1}'],
  })
  assert.deepEqual(stats([], [{ stats: '{bad', findings_count: 'x' }]), { reviews: 0, findings: 0, posted: 0, discarded: 0 })
  assert.equal(parseJson(undefined, 5), 5)
})

test('coverage reads a full record', () => {
  const c = coverage({ coverage: JSON.stringify({ complete: true, mode: 'sliced', slices: [{ name: 's0', paths: ['a.rs'], changed: 40, risk: 13, reasons: ['auth'], passes: [{ stage: 'find', status: 'done' }] }], beyond: ['b.rs'], skipped: [], rule_files: ['AGENTS.md'], limitations: ['x'] }) })
  assert.equal(c.complete, true)
  assert.equal(c.slices[0].passes[0].stage, 'find')
  assert.deepEqual(c.rule_files, ['AGENTS.md'])
})

test('runPasses keeps one run, in stage then numeric unit order', () => {
  const passes = [
    { run_id: 'r', stage: 'verify', unit: 'c0' },
    { run_id: 'r', stage: 'find', unit: 's10' },
    { run_id: 'r', stage: 'find', unit: 's2' },
    { run_id: 'other', stage: 'triage', unit: '' },
    { run_id: 'r', stage: 'triage', unit: '' },
  ]
  assert.deepEqual(runPasses(passes, 'r').map((p) => `${p.stage}/${p.unit}`), ['triage/', 'find/s2', 'find/s10', 'verify/c0'])
  assert.deepEqual(runPasses(passes, ''), [])
})

test('stats count done runs, findings, posted and discarded plus rejected', () => {
  const runs = [{ status: 'done' }, { status: 'done' }, { status: 'failed' }]
  const drafts = [
    { status: 'posted', findings_count: 3, stats: '{"rejected":2}' },
    { status: 'discarded', findings_count: 1, stats: '' },
    { status: 'draft', findings_count: 2, stats: '{"rejected":1}' },
  ]
  assert.deepEqual(stats(runs, drafts), { reviews: 2, findings: 6, posted: 1, discarded: 4 })
})

test('usage sums every stage in pipeline order', () => {
  const rows = usage([
    { stage: 'find', status: 'done', turns: 3, model_calls: 3, tool_calls: 10, prompt_bytes: 100, answer_bytes: 20, ms: 500 },
    { stage: 'find', status: 'failed', turns: 1, model_calls: 1, tool_calls: 0, prompt_bytes: 50, answer_bytes: 0, ms: 100 },
    { stage: 'audit', status: 'skipped' },
    { stage: 'unknown', status: 'done', turns: 9 },
  ])
  assert.deepEqual(rows.map((r) => r.stage), STAGES)
  assert.deepEqual(rows.find((r) => r.stage === 'find'), { stage: 'find', passes: 2, skipped: 0, failures: 1, turns: 4, model_calls: 4, tool_calls: 10, prompt_bytes: 150, answer_bytes: 20, ms: 600 })
  assert.equal(rows.find((r) => r.stage === 'audit').skipped, 1)
})

test('stage order is fixed', () => {
  assert.deepEqual(STAGES, ['triage', 'find', 'cross_check', 'second_look', 'audit', 'verify', 'escalate', 'write', 'suggest'])
})

test('events are newest first', () => {
  assert.deepEqual(events([{ at: '1' }, { at: '3' }, { at: '2' }]).map((e) => e.at), ['3', '2', '1'])
})

// ---- local reviews ----
const local = page
const { validDir, validate: validateLocal } = page

const localTarget = { target_id: 'local:o/r:/Users/me/src/r', repo: 'o/r', pr_state: 'local', stage: 'reviewed' }
const localDraft = { draft_id: 'd1', target_id: localTarget.target_id, status: 'draft' }
const verified = { draft_id: 'd1', verified: true, verified_against: 'the working tree', mismatches: '[]', root: '/Users/me/src/r' }

test('local targets go to the Local lane whatever their stage', () => {
  for (const stage of ['queued', 'reviewing', 'reviewed', 'failed']) assert.equal(local.lane({ ...localTarget, stage }, localDraft), 'local')
  assert.equal(local.LANES[0].id, 'local')
})

test('the working tree folder comes from the target id', () => {
  assert.equal(local.localRoot(localTarget), '/Users/me/src/r')
  assert.equal(local.localRoot({ target_id: 'o/r#1' }), '')
})

test('local reviews offer review again, edit and discard but never the pull request actions', () => {
  const actions = local.availableActions(localTarget, localDraft)
  assert.deepEqual(actions, ['edit', 'discard', 'local'])
  assert.equal(local.actionCommand('post', localTarget, localDraft), null)
  const again = local.actionCommand('local', localTarget, localDraft)
  assert.equal(again.path, '/Users/me/src/r')
  assert.equal(again.origin, 'page')
})

test('posting a local review needs a verified record and a pull request number', () => {
  assert.equal(local.recordCommand('post', localTarget, localDraft, verified, ''), null)
  assert.equal(local.recordCommand('post', localTarget, localDraft, { ...verified, verified: false }, '12'), null)
  assert.equal(local.recordCommand('post', localTarget, { ...localDraft, status: 'posted' }, verified, '12'), null)
  const post = local.recordCommand('post', localTarget, localDraft, verified, '12')
  assert.equal(post.action, 'post')
  assert.deepEqual(JSON.parse(post.payload), { number: 12 })
  assert.equal(post.path, undefined)
})

test('checks go against the working tree (bound) or a pull request (by number)', () => {
  const tree = local.recordCommand('check_tree', localTarget, localDraft, verified)
  assert.equal(tree.path, '/Users/me/src/r')
  assert.equal(tree.payload, '')
  assert.equal(local.recordCommand('check_pull', localTarget, localDraft, verified, 'x'), null)
  assert.deepEqual(JSON.parse(local.recordCommand('check_pull', localTarget, localDraft, verified, '7').payload), { number: 7 })
  assert.equal(local.recordCommand('check_tree', { target_id: 'o/r#1' }, localDraft, verified), null)
})

test('record status reads mismatches safely', () => {
  assert.equal(local.recordStatus(verified).verified, true)
  const bad = local.recordStatus({ verified: false, mismatches: '["a.rs:1-3 reads differently"]' })
  assert.equal(bad.verified, false)
  assert.equal(bad.mismatches.length, 1)
  assert.deepEqual(local.recordStatus({ verified: false, mismatches: 'not json' }).mismatches, [])
  assert.equal(local.recordStatus(null).label, 'No record')
  assert.equal(local.recordFor(localDraft, [verified]), verified)
})

test('local folders must be absolute and plain', () => {
  assert.ok(validDir('/Users/me/src/r'))
  assert.ok(validDir('/Users/me/src/r/'))
  for (const bad of ['', '/', 'rel/path', '/a/../b', '/a/./b', '/a//b']) assert.equal(validDir(bad), false, bad)
  assert.ok(validateLocal({ repos: [{ name: 'o/r', local_paths: ['/x/y'] }] }).ok !== false)
  const refused = validateLocal({ repos: [{ name: 'o/r', local_paths: ['x/y'] }] })
  assert.ok(refused && (refused.ok === false || typeof refused === 'string' || refused.error), JSON.stringify(refused))
})

test('review receipts are an explicit action on verified local drafts', () => {
  const request = page.recordCommand('post_receipt', localTarget, localDraft, verified, '12')
  assert.equal(request.action, 'post')
  assert.deepEqual(JSON.parse(request.payload), { number: 12, receipt: true })
  assert.equal(page.recordCommand('post_receipt', localTarget, localDraft, { verified: false }, '12'), null)
})

test('review links stay on the posted repository and pull request', () => {
  const url = 'https://github.com/o/r/pull/12#pullrequestreview-34'
  const draft = { status: 'posted', repo: 'o/r', number: 12, posted_url: url }
  assert.equal(page.reviewLink(draft), url)
  assert.equal(page.reviewLink({ ...draft, number: 13 }), '')
  assert.equal(page.reviewLink({ ...draft, repo: 'o/other' }), '')
  assert.equal(page.reviewLink({ ...draft, status: 'draft' }), '')
  assert.equal(page.reviewLink({ ...draft, posted_url: url.replace('github.com', 'example.org') }), '')
})

test('review priority tracks the retained draft without counting a file twice', () => {
  const scope = { complete: true, mode: 'local', skipped: [], limitations: [], beyond: [] }
  const draft = {
    coverage: JSON.stringify(scope),
    findings: JSON.stringify(['blocker', 'blocker', 'issue', 'nit'].map((severity, i) =>
      ({ path: i === 3 ? 'b' : 'a', fingerprint: String(i), severity })))
  }
  assert.deepEqual(page.reviewOverview(draft), {
    score: 5, label: 'Multiple blockers', blockers: 2, issues: 1, nits: 1, files: 2
  })
  const removed = []
  for (let i = 0; i < 4; i++) {
    removed.push(String(i))
    assert.equal(page.reviewOverview(draft, removed).score, 4 - i)
  }
  assert.equal(page.reviewOverview(draft, [], true).score, null)
  for (const change of [{ complete: false }, { mode: 'incremental' }, { skipped: ['x'] }, { limitations: ['x'] }]) {
    assert.equal(page.reviewOverview({ ...draft, coverage: JSON.stringify({ ...scope, ...change }) }).score, null)
  }
  assert.equal(page.reviewOverview({ ...draft, findings: 'broken' }), null)
})
