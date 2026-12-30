import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'

const path = new URL('../ux/inbox/plugin.js', import.meta.url)
const source = await readFile(path, 'utf8')
const stubs = {
  "import { Badge, Button, EmptyState, ErrorState, Hint, Input, LoadingState, NAV_AREA, PLUGIN_PAGE_AREA, Page, Tabs } from '@gents/ux-sdk'":
    "const Badge = null, Button = null, EmptyState = null, ErrorState = null, Hint = null, Input = null, LoadingState = null, NAV_AREA = 'nav', PLUGIN_PAGE_AREA = 'plugin.pages', Page = null, Tabs = null",
  "import { useCallback, useEffect, useRef, useState } from 'react'":
    'const useCallback = null, useEffect = null, useRef = null, useState = null',
  "import { jsx, jsxs } from 'react/jsx-runtime'": 'const jsx = null, jsxs = null',
}
let testSource = source
for (const [original, replacement] of Object.entries(stubs)) {
  assert.ok(testSource.includes(original), `Missing expected import: ${original}`)
  testSource = testSource.replace(original, replacement)
}
const module = await import(`data:text/javascript;base64,${Buffer.from(testSource).toString('base64')}`)
const { loadNotices, loadInbox, sortNotices, openCount, sessionRoute, unseenOpen } = module
const { greeting, triage, waiting, matches, ago, connectionState, agentName, actionsFor, act, pendingActions } = module
const { loadQuestions, questionPrompt, sortQuestions } = module
const { rowLink, sessionTitle, initial } = module
const plugin = module.default

function context(call) {
  let node = 'node-a'
  return {
    ctx: {
      shell: { selectedDeployment: () => ({ nodeDid: node }) },
      data: { call, supportsExpectedNode: true },
    },
    setNode(value) { node = value },
  }
}

const notice = (id, status, created_at, extra = {}) => ({ notice_id: id, status, created_at, ...extra })

test('lists open notices first, newest first, and counts the open ones', () => {
  const rows = [
    notice('a#1', 'dismissed', '2026-12-17T10:00:00Z'),
    notice('b#1', 'open', '2026-12-17T08:00:00Z'),
    notice('c#1', 'open', '2026-12-17T09:00:00Z'),
    notice('d#1', 'expired', '2026-12-17T11:00:00Z'),
  ]
  assert.deepEqual(sortNotices(rows).map((row) => row.notice_id), ['c#1', 'b#1', 'a#1', 'd#1'])
  assert.equal(openCount(rows), 2)
  assert.equal(openCount([]), 0)
})

test('reads every page through the one query of its surface, on the node it started on', async () => {
  const calls = []
  const { ctx } = context(async (surface, tool, args, node) => {
    calls.push({ surface, tool, args, node })
    if (args.offset === 0) return { kind: 'query', output: { results: [notice('a#1', 'open', '2026-12-17T08:00:00Z')], next_offset: 1 } }
    return { kind: 'query', output: { results: [notice('b#1', 'open', '2026-12-17T09:00:00Z')] } }
  })
  const listing = await loadNotices(ctx, 'open')
  assert.deepEqual(listing.notices.map((row) => row.notice_id), ['b#1', 'a#1'])
  assert.deepEqual(calls.map(({ args }) => args.offset), [0, 1])
  assert.ok(calls.every(({ surface, tool, node, args }) => surface === 'inbox-page' && tool === 'list_notices' && node === 'node-a' && args.status === 'open'))
  const all = context(async (_surface, _tool, args) => {
    assert.equal('status' in args, false)
    return { kind: 'query', output: { results: [] } }
  })
  assert.deepEqual((await loadNotices(all.ctx)).notices, [])
})

test('refuses a cursor that does not advance, a runtime switch and a host that cannot bind the node', async () => {
  const stuck = context(async () => ({ kind: 'query', output: { results: [], next_offset: 0 } }))
  await assert.rejects(loadNotices(stuck.ctx, 'open'), /paged safely/)
  const changed = context(async () => {
    changed.setNode('node-b')
    return { kind: 'query', output: { results: [] } }
  })
  await assert.rejects(loadNotices(changed.ctx, 'open'), /runtime changed/)
  let called = false
  const unbound = context(async () => { called = true })
  unbound.ctx.data.supportsExpectedNode = false
  await assert.rejects(loadNotices(unbound.ctx, 'open'), /Update Gents/)
  assert.equal(called, false)
})

test('marks a value the host cut short instead of passing it off as whole', async () => {
  const { ctx } = context(async () => ({ kind: 'query', output: {
    results: [notice('a#1', 'open', '2026-12-17T08:00:00Z', { summary: 'partial' })],
    field_recovery: [{ row: 0, doc_id: 'physical', field: 'summary', total_bytes: 9000 }],
  } }))
  const [row] = (await loadNotices(ctx, 'open')).notices
  assert.equal(row.cut, true)
})

test('opens the session a notice came from, and nothing for a notice without one', () => {
  assert.deepEqual(sessionRoute(notice('a#1', 'open', '', { session_id: 'session-1' })), { name: 'session', sessionId: 'session-1' })
  assert.equal(sessionRoute(notice('a#1', 'open', '')), null)
  assert.equal(sessionRoute(notice('a#1', 'open', '', { session_id: '' })), null)
})

test('notifies only about open notices it has not seen', () => {
  const rows = [notice('a#1', 'open', ''), notice('b#1', 'open', ''), notice('c#1', 'dismissed', '')]
  assert.deepEqual(unseenOpen(rows, ['a#1']).map((row) => row.notice_id), ['b#1'])
  assert.deepEqual(unseenOpen(rows, ['a#1', 'b#1']), [])
})

test('registers a nav entry and a page under the inbox id, declares its one notification kind and changes nothing', () => {
  assert.equal(plugin.id, 'inbox')
  assert.deepEqual(plugin.notifications.map((kind) => kind.kind), ['notice'])
  const registered = []
  const calls = []
  plugin.register({
    registerMany: (items) => registered.push(...items),
    setInterval: () => () => {},
    storage: { get: (_key, fallback) => fallback, set: () => {} },
    notify: async () => ({ status: 'sent', via: 'app' }),
    shell: { selectedDeployment: () => null },
    data: { supportsExpectedNode: true, call: async (...args) => { calls.push(args); return { kind: 'query', output: { results: [] } } } },
  })
  assert.deepEqual(registered.map((item) => [item.id, item.area]), [['nav', 'nav'], ['page', 'plugin.pages']])
  assert.deepEqual(registered[0].data.to, { name: 'plugin', pluginId: 'inbox' })
  assert.equal(calls.length, 0)
})

test('greets by the hour, with a plain hello late at night', () => {
  assert.deepEqual([3, 5, 11, 12, 17, 18, 22, 23].map(greeting), [
    'Hello', 'Good morning', 'Good morning', 'Good afternoon', 'Good afternoon', 'Good evening', 'Good evening', 'Hello',
  ])
})

test('groups notices worst first, newest first in each group, and says what is waiting', () => {
  const rows = [
    notice('done#1', 'open', '2026-12-17T08:00:00Z', { kind: 'finished' }),
    notice('flag#1', 'open', '2026-12-17T08:00:00Z', { kind: 'flag' }),
    notice('flag#2', 'acknowledged', '2026-12-17T09:00:00Z', { kind: 'flag' }),
    notice('odd#1', 'open', '2026-12-17T07:00:00Z', { kind: 'mystery' }),
    notice('fail#1', 'open', '2026-12-17T06:00:00Z', { kind: 'failed' }),
  ]
  const groups = triage(rows)
  assert.deepEqual(groups.map((g) => [g.key, g.label, g.items.map((row) => row.notice_id)]), [
    ['wrong', 'Went wrong', ['fail#1']],
    ['look', 'Worth a look', ['flag#2', 'flag#1', 'odd#1']],
    ['done', 'Done', ['done#1']],
  ])
  assert.equal(waiting(groups), '1 went wrong · 2 worth a look')
  assert.equal(waiting(triage([notice('flag#2', 'acknowledged', '', { kind: 'flag' }), notice('done#1', 'open', '', { kind: 'finished' })])), 'All caught up')
  assert.deepEqual(triage([]), [])
})

test('searches titles, summaries and keys, ignoring case and spaces around the words', () => {
  const row = notice('deploy#1', 'open', '', { key: 'deploy', title: 'Nightly build', summary: 'The Linux job failed' })
  assert.equal(matches(row, ''), true)
  assert.equal(matches(row, '  LINUX '), true)
  assert.equal(matches(row, 'nightly'), true)
  assert.equal(matches(row, 'deploy'), true)
  assert.equal(matches(row, 'windows'), false)
})

test('says how long ago a notice came in a few characters', () => {
  const now = Date.parse('2026-12-17T12:00:00Z')
  assert.equal(ago('2026-12-17T11:59:40Z', now), 'now')
  assert.equal(ago('2026-12-17T11:55:00Z', now), '5m')
  assert.equal(ago('2026-12-17T09:00:00Z', now), '3h')
  assert.equal(ago('2026-12-15T12:00:00Z', now), '2d')
  assert.match(ago('2026-11-01T12:00:00Z', now), /Nov|11/)
  assert.equal(ago(null, now), '')
})

test('says how the runtime connection stands, quietly while it is connected', () => {
  const node = (runtimeConnection, extra = {}) => ({ nodeDid: 'node-a', label: 'Studio', runtimeConnection, ...extra })
  assert.equal(connectionState(null, false), null)
  assert.equal(connectionState(node('connected'), false), null)
  assert.deepEqual(connectionState(node(null), false), { kind: 'loading', line: 'Connecting to Studio', detail: 'Waiting for the authenticated runtime connection.' })
  assert.equal(connectionState(node(null), true), null)
  assert.equal(connectionState(node('disconnected'), false).line, 'Reconnecting to Studio')
  assert.equal(connectionState(node('disconnected'), false).kind, 'unavailable')
  assert.equal(connectionState(node('refused', { node: { displayName: 'Lab' } }), true).kind, 'stale')
  assert.equal(connectionState(node('refused', { node: { displayName: 'Lab' } }), true).line, 'Lab doesn’t accept this app')
  assert.equal(connectionState(node('noEndpoint'), false).line, 'Studio has no address')
})

test('names the Agent that filed a notice, or keeps the end of its DID', () => {
  const deployment = { nodeDid: 'node-a', agents: [{ agentDid: 'did:key:z6Mkagent01', displayName: 'Scout' }] }
  assert.equal(agentName('did:key:z6Mkagent01', deployment), 'Scout')
  assert.equal(agentName('did:key:z6Mkother99', deployment), 'Unknown agent …ther99')
  assert.equal(agentName(null, deployment), 'Unknown agent')
  assert.equal(agentName('did:key:z6Mkagent01', null), 'Unknown agent …gent01')
})

test('offers acknowledge only on an open notice and dismiss until it is closed', () => {
  assert.deepEqual(actionsFor(notice('a#1', 'open', '')), ['acknowledge', 'dismiss'])
  assert.deepEqual(actionsFor(notice('a#1', 'acknowledged', '')), ['dismiss'])
  assert.deepEqual(actionsFor(notice('a#1', 'dismissed', '')), [])
  assert.deepEqual(actionsFor(notice('a#1', 'expired', '')), [])
})

test('acts by creating a pending action on the node the notice came from', async () => {
  const calls = []
  const { ctx } = context(async (...args) => {
    calls.push(args)
    return { kind: 'create', output: { ok: true } }
  })
  const now = Date.parse('2026-12-17T12:00:00Z')
  await act(ctx, 'node-a', notice('a#1', 'open', ''), 'dismiss', now)
  assert.deepEqual(calls, [['inbox-page', 'act_on_notice', { notice_id: 'a#1', action: 'dismiss', status: 'pending', created_at: '2026-12-17T12:00:00.000Z' }, 'node-a']])
  await assert.rejects(act(ctx, 'node-a', notice('a#1', 'dismissed', ''), 'dismiss', now), /already/)
  await assert.rejects(act(ctx, 'node-a', notice('a#1', 'acknowledged', ''), 'acknowledge', now), /already/)
  assert.equal(calls.length, 1)
  const odd = context(async () => ({ kind: 'query', output: { results: [] } }))
  await assert.rejects(act(odd.ctx, 'node-a', notice('a#1', 'open', ''), 'dismiss', now), /not recorded/)
  const unbound = context(async () => { throw new Error('called') })
  unbound.ctx.data.supportsExpectedNode = false
  await assert.rejects(act(unbound.ctx, 'node-a', notice('a#1', 'open', ''), 'dismiss', now), /Update Gents/)
})

test('shows an action as pending until the notice it names changes status', () => {
  const rows = [notice('a#1', 'open', ''), notice('b#1', 'acknowledged', ''), notice('c#1', 'dismissed', ''), notice('d#1', 'open', '')]
  const actions = [
    { notice_id: 'a#1', action: 'dismiss' },
    { notice_id: 'b#1', action: 'acknowledge' },
    { notice_id: 'b#1', action: 'dismiss' },
    { notice_id: 'c#1', action: 'dismiss' },
    { notice_id: 'gone#1', action: 'dismiss' },
  ]
  assert.deepEqual([...pendingActions(rows, actions)], [['a#1', 'dismiss'], ['b#1', 'dismiss']])
})

test('reads open and acknowledged notices, the pending actions and the open questions, all from one node', async () => {
  const calls = []
  const { ctx } = context(async (surface, tool, args, node) => {
    calls.push([tool, args.status, node])
    if (tool === 'list_actions') return { kind: 'query', output: { results: [{ notice_id: 'a#1', action: 'dismiss' }] } }
    if (tool === 'list_questions') return { kind: 'query', output: { results: [question('Release channel', '2026-12-17T08:00:00Z')] } }
    return { kind: 'query', output: { results: [notice(args.status === 'open' ? 'a#1' : 'b#1', args.status, '2026-12-17T08:00:00Z')] } }
  })
  const inbox = await loadInbox(ctx)
  assert.equal(inbox.node, 'node-a')
  assert.deepEqual(inbox.notices.map((row) => row.notice_id), ['a#1', 'b#1'])
  assert.deepEqual(inbox.actions, [{ notice_id: 'a#1', action: 'dismiss' }])
  assert.deepEqual(inbox.questions.map((row) => row.title), ['Release channel'])
  assert.equal(inbox.questionsUnavailable, false)
  assert.deepEqual(calls, [['list_notices', 'open', 'node-a'], ['list_notices', 'acknowledged', 'node-a'], ['list_actions', 'pending', 'node-a'], ['list_questions', 'open', 'node-a']])
  const switched = context(async (_surface, tool) => {
    if (tool === 'list_actions') switched.setNode('node-b')
    return { kind: 'query', output: { results: [] } }
  })
  await assert.rejects(loadInbox(switched.ctx), /runtime changed/)
})

const question = (title, created_at, extra = {}) => ({
  title,
  question: JSON.stringify({ prompt: `${title}?`, options: [{ id: 'a', label: 'A' }, { id: 'b', label: 'B' }] }),
  status: 'open',
  asker_did: 'did:key:z6Mkagent01',
  session_id: 'session-1',
  created_at,
  updated_at: created_at,
  ...extra,
})

test('reads every page of the open questions put to the reader, newest first, on the node it started on', async () => {
  const calls = []
  const { ctx } = context(async (surface, tool, args, node) => {
    calls.push({ surface, tool, args, node })
    if (args.offset === 0) return { kind: 'query', output: { results: [question('Older', '2026-12-17T08:00:00Z')], next_offset: 1 } }
    return { kind: 'query', output: { results: [question('Newer', '2026-12-17T09:00:00Z')] } }
  })
  const rows = await loadQuestions(ctx, 'node-a')
  assert.deepEqual(rows.map((row) => row.title), ['Newer', 'Older'])
  assert.deepEqual(rows.map((row) => row.prompt), ['Newer?', 'Older?'])
  assert.deepEqual(calls.map(({ args }) => args.offset), [0, 1])
  assert.ok(calls.every(({ surface, tool, node, args }) => surface === 'inbox-page' && tool === 'list_questions' && node === 'node-a' && args.status === 'open'))
  assert.deepEqual(calls[0].args.fields, ['title', 'question', 'status', 'asker_did', 'session_id', 'created_at', 'updated_at'])
  assert.deepEqual(sortQuestions([question('b', '2026-12-17T08:00:00Z'), question('a', '2026-12-17T08:00:00Z')]).map((row) => row.title), ['a', 'b'])
})

test('refuses a runtime switch and a cursor that does not advance while reading questions', async () => {
  const changed = context(async () => {
    changed.setNode('node-b')
    return { kind: 'query', output: { results: [] } }
  })
  await assert.rejects(loadQuestions(changed.ctx, 'node-a'), /runtime changed/)
  const stuck = context(async () => ({ kind: 'query', output: { results: [], next_offset: 0 } }))
  await assert.rejects(loadQuestions(stuck.ctx, 'node-a'), /paged safely/)
})

test('shows the prompt a question asks, and only its title when the question does not parse, never throwing', () => {
  assert.equal(questionPrompt(question('Release channel', '')), 'Release channel?')
  assert.equal(questionPrompt({ title: 'Plain', question: 'not json {' }), null)
  assert.equal(questionPrompt({ title: 'No prompt', question: JSON.stringify({ options: [] }) }), null)
  assert.equal(questionPrompt({ title: 'Odd prompt', question: JSON.stringify({ prompt: 7 }) }), null)
  assert.equal(questionPrompt({ title: 'Blank prompt', question: JSON.stringify({ prompt: '  ' }) }), null)
  assert.equal(questionPrompt({ title: 'A list', question: '[1, 2]' }), null)
  assert.equal(questionPrompt({ title: 'Null', question: 'null' }), null)
  assert.equal(questionPrompt({ title: 'Missing' }), null)
  assert.equal(questionPrompt({ title: 'Number', question: 12 }), null)
})

test('marks a question the host cut short and keeps its title', async () => {
  const { ctx } = context(async () => ({ kind: 'query', output: {
    results: [question('Long one', '2026-12-17T08:00:00Z', { question: '{"prompt": "cut sho' })],
    field_recovery: [{ row: 0, doc_id: 'physical', field: 'question', total_bytes: 90000 }],
  } }))
  const [row] = await loadQuestions(ctx, 'node-a')
  assert.equal(row.cut, true)
  assert.equal(row.title, 'Long one')
  assert.equal(row.prompt, null)
})

test('opens the session a question was asked in, and offers no link for a question without one', () => {
  assert.deepEqual(sessionRoute(question('q', '')), { name: 'session', sessionId: 'session-1' })
  assert.equal(sessionRoute(question('q', '', { session_id: null })), null)
  assert.equal(sessionRoute(question('q', '', { session_id: '' })), null)
})

test('still loads the notices when the runtime refuses the question query or has no Question collection', async () => {
  for (const failure of ['surface "inbox-page" has no tool "list_questions"', 'Cannot query field "Question" on type "Query"', 'collection "Question" not found']) {
    const { ctx } = context(async (_surface, tool, args) => {
      if (tool === 'list_questions') throw new Error(failure)
      if (tool === 'list_actions') return { kind: 'query', output: { results: [] } }
      return { kind: 'query', output: { results: args.status === 'open' ? [notice('a#1', 'open', '2026-12-17T08:00:00Z')] : [] } }
    })
    const inbox = await loadInbox(ctx)
    assert.deepEqual(inbox.notices.map((row) => row.notice_id), ['a#1'])
    assert.deepEqual(inbox.questions, [])
    assert.equal(inbox.questionsUnavailable, true)
  }
  const odd = context(async (_surface, tool) => (tool === 'list_questions' ? { kind: 'create', output: {} } : { kind: 'query', output: { results: [] } }))
  const inbox = await loadInbox(odd.ctx)
  assert.equal(inbox.questionsUnavailable, true)
  const switched = context(async (_surface, tool) => {
    if (tool === 'list_questions') {
      switched.setNode('node-b')
      throw new Error('gone')
    }
    return { kind: 'query', output: { results: [] } }
  })
  await assert.rejects(loadInbox(switched.ctx), /runtime changed/)
})

test('counts the open questions with the notices that need a look', () => {
  const groups = triage([
    notice('fail#1', 'open', '', { kind: 'failed' }),
    notice('flag#1', 'open', '', { kind: 'flag' }),
    notice('done#1', 'open', '', { kind: 'finished' }),
  ])
  assert.equal(waiting(groups, 2), '2 need an answer · 1 went wrong · 1 worth a look')
  assert.equal(waiting(groups, 1), '1 needs an answer · 1 went wrong · 1 worth a look')
  assert.equal(waiting([], 3), '3 need an answer')
  assert.equal(waiting(groups), '1 went wrong · 1 worth a look')
  assert.equal(waiting([], 0), 'All caught up')
})

test('searches a question by its title and prompt', () => {
  const row = { ...question('Release channel', ''), prompt: 'Which channel ships first?' }
  assert.equal(matches(row, 'release'), true)
  assert.equal(matches(row, 'SHIPS'), true)
  assert.equal(matches(row, 'nightly'), false)
})

test('the page offers no way to answer, dismiss or withdraw a question and adds no notification for one', () => {
  assert.doesNotMatch(source, /question_reply|answer_question|withdraw|ctx\.send|\.send\(/)
  assert.deepEqual(plugin.notifications.map((kind) => kind.kind), ['notice'])
  assert.match(source, /'Needs an answer'/)
})

test('a whole row opens its session by pointer, Enter or Space, and a button inside keeps its own click', () => {
  const went = []
  const ctx = { shell: { navigate: (route) => went.push(route) } }
  const route = { name: 'session', sessionId: 'session-1' }
  const link = rowLink(ctx, route, 'Open the session of Build')
  assert.equal(link.role, 'link')
  assert.equal(link.tabIndex, 0)
  assert.equal(link['aria-label'], 'Open the session of Build')
  const row = {}
  const inside = (button) => ({ closest: (selector) => (selector === 'button' && button ? {} : null) })
  link.onClick({ target: inside(false), currentTarget: row })
  assert.deepEqual(went, [route])
  link.onClick({ target: inside(true), currentTarget: row })
  assert.equal(went.length, 1)
  for (const key of ['Enter', ' ']) {
    let prevented = false
    link.onKeyDown({ key, target: row, currentTarget: row, preventDefault: () => { prevented = true } })
    assert.equal(prevented, true)
  }
  assert.equal(went.length, 3)
  /* a key pressed inside the row, on its buttons, is theirs; other keys do nothing */
  link.onKeyDown({ key: 'Enter', target: {}, currentTarget: row, preventDefault: () => assert.fail('not the row') })
  link.onKeyDown({ key: 'a', target: row, currentTarget: row, preventDefault: () => assert.fail('not a key that opens') })
  assert.equal(went.length, 3)
})

test('a row without a session is a plain row', () => {
  assert.deepEqual(rowLink({ shell: { navigate: () => assert.fail('nowhere to go') } }, null, 'x'), {})
})

test('says where a row came from by its session title, or Session when the runtime does not list it', () => {
  const deployment = { sessions: [{ sessionId: 'session-1', title: ' Nightly build ' }, { sessionId: 'session-2', title: '' }] }
  assert.equal(sessionTitle('session-1', deployment), 'Nightly build')
  assert.equal(sessionTitle('session-2', deployment), 'Session')
  assert.equal(sessionTitle('session-9', deployment), 'Session')
  assert.equal(sessionTitle('session-1', null), 'Session')
  assert.equal(sessionTitle(null, deployment), null)
  assert.equal(sessionTitle('', deployment), null)
})

test('stands an Agent beside its rows by its first letter', () => {
  assert.equal(initial('engineer'), 'E')
  assert.equal(initial('  Reviewer'), 'R')
  assert.equal(initial(''), '?')
  assert.equal(initial(undefined), '?')
})

test('rows show who sent them, the title, the kind, where they came from and the time; a question shows its prompt only over its title', () => {
  const row = source.slice(source.indexOf('function Row('), source.indexOf('function NoticeRow('))
  for (const part of ['inbox-avatar', 'inbox-title', 'inbox-kind', 'inbox-sender', 'inbox-from', 'inbox-row-side', 'inbox-glyph'])
    assert.ok(row.includes(part), `the row draws ${part}`)
  const question = source.slice(source.indexOf('function QuestionRow('), source.indexOf('/** The open questions put to the reader'))
  assert.match(question, /hint: question\.prompt/)
  assert.doesNotMatch(question, /summary:/)
  assert.doesNotMatch(question, /side:/)
  assert.match(question, /Open the session to answer/)
  assert.match(question, /kind: QUESTION_KIND/)
  assert.doesNotMatch(source, /Answer in its session/)
  /* the whole row is the way in: no "Open session" button is left in a row */
  assert.doesNotMatch(source.slice(source.indexOf('function Row('), source.indexOf('function Welcome(')), /'Open session'/)
})

test('marks a question with its glyph, and searches from an icon button', () => {
  assert.match(source, /const QUESTION_KIND = \{ label: 'Question', glyph: 'question' \}/)
  const page = source.slice(source.indexOf('function InboxPage('))
  assert.match(page, /size: 'icon-sm'.*'aria-label': 'Search'.*Glyph, \{ name: 'search'/)
})
