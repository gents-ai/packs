import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'

const path = new URL('../ux/inbox/plugin.js', import.meta.url)
const source = await readFile(path, 'utf8')
const stubs = {
  "import { Button, NAV_AREA, PLUGIN_PAGE_AREA } from '@gents/ux-sdk'":
    "const Button = null, NAV_AREA = 'nav', PLUGIN_PAGE_AREA = 'plugin.pages'",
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
const { loadNotices, sortNotices, openCount, sessionRoute, unseenOpen } = module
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
