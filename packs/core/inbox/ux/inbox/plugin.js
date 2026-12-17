import { Button, NAV_AREA, PLUGIN_PAGE_AREA } from '@gents/ux-sdk'
import { useCallback, useEffect, useRef, useState } from 'react'
import { jsx, jsxs } from 'react/jsx-runtime'

const SURFACE = 'inbox-page'
const TOOL = 'list_notices'
const FIELDS = ['notice_id', 'key', 'kind', 'title', 'summary', 'status', 'agent_did', 'session_id', 'expires_at', 'created_at', 'updated_at']
const PAGE_SIZE = 200
const MAX_NOTICES = 5000
const STATUS_ORDER = { open: 0, acknowledged: 1, dismissed: 2, expired: 3 }
const KIND_LABEL = { finished: 'Finished', failed: 'Failed', flag: 'Flag' }
const SEEN_KEY = 'seen'
const POLL_MS = 60000

export async function loadNotices(ctx, status) {
  if (!ctx.data.supportsExpectedNode) throw new Error('Update Gents to read the inbox safely when switching runtimes.')
  const node = ctx.shell.selectedDeployment()?.nodeDid
  if (!node) throw new Error('Select a runtime to read its inbox.')
  const rows = []
  let offset = 0
  for (;;) {
    const args = { fields: FIELDS, offset, limit: PAGE_SIZE, ...(status ? { status } : {}) }
    const result = await ctx.data.call(SURFACE, TOOL, args, node)
    if (ctx.shell.selectedDeployment()?.nodeDid !== node) throw new Error('The selected runtime changed while loading the inbox.')
    if (result?.kind !== 'query' || !Array.isArray(result.output?.results)) throw new Error('The inbox is unavailable.')
    const out = result.output
    const cut = new Set((out.field_recovery ?? []).map((recovery) => recovery.row))
    out.results.forEach((row, index) => rows.push(cut.has(index) ? { ...row, cut: true } : row))
    if (out.next_offset == null) return { node, notices: sortNotices(rows) }
    if (!Number.isInteger(out.next_offset) || out.next_offset <= offset || out.next_offset > MAX_NOTICES) throw new Error('The inbox could not be paged safely.')
    offset = out.next_offset
  }
}

export function sortNotices(rows) {
  const rank = (row) => STATUS_ORDER[row.status] ?? 4
  const time = (row) => Date.parse(row.created_at ?? '') || 0
  return [...rows].sort((a, b) => rank(a) - rank(b) || time(b) - time(a) || String(a.notice_id).localeCompare(String(b.notice_id)))
}

export function openCount(rows) {
  return rows.filter((row) => row.status === 'open').length
}

export function sessionRoute(notice) {
  return typeof notice.session_id === 'string' && notice.session_id ? { name: 'session', sessionId: notice.session_id } : null
}

export function unseenOpen(rows, seen) {
  const known = new Set(seen)
  return rows.filter((row) => row.status === 'open' && !known.has(row.notice_id))
}

async function notifyNew(ctx) {
  let listing
  try {
    listing = await loadNotices(ctx, 'open')
  } catch {
    return
  }
  const stored = ctx.storage.get(SEEN_KEY, null)
  const open = listing.notices
  const ids = open.map((row) => row.notice_id)
  if (Array.isArray(stored)) {
    for (const notice of unseenOpen(open, stored).slice(0, 3)) {
      await ctx.notify({ kind: 'notice', title: String(notice.title ?? 'New notice').slice(0, 80), ...(notice.summary ? { body: String(notice.summary).slice(0, 160) } : {}) })
    }
  }
  ctx.storage.set(SEEN_KEY, ids)
}

function when(value) {
  const time = Date.parse(value ?? '')
  return Number.isFinite(time) ? new Date(time).toLocaleString() : ''
}

function NoticeRow({ ctx, notice }) {
  const route = sessionRoute(notice)
  return jsxs('li', { className: `inbox-notice inbox-${notice.status ?? 'unknown'}`, children: [
    jsxs('div', { className: 'inbox-notice-head', children: [
      jsx('span', { className: `inbox-kind inbox-kind-${notice.kind ?? 'flag'}`, children: KIND_LABEL[notice.kind] ?? 'Notice' }),
      jsx('strong', { children: notice.title ?? notice.key ?? notice.notice_id }),
      notice.status !== 'open' ? jsx('span', { className: 'inbox-status', children: notice.status }) : null,
    ] }),
    notice.summary ? jsx('p', { className: 'inbox-summary', children: notice.cut ? `${notice.summary}...` : notice.summary }) : null,
    jsxs('div', { className: 'inbox-meta', children: [
      jsx('small', { children: `${notice.key ?? ''} · ${when(notice.updated_at ?? notice.created_at)}` }),
      notice.status === 'open' && notice.expires_at ? jsx('small', { children: `expires ${when(notice.expires_at)}` }) : null,
      route ? jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => ctx.shell.navigate(route), children: 'Open session' }) : null,
    ] }),
  ] })
}

function InboxPage({ ctx }) {
  const [state, setState] = useState({ loading: true, notices: [], error: null, all: false })
  const showAll = useRef(false)
  const refresh = useCallback(async (all) => {
    showAll.current = all
    setState((prev) => ({ ...prev, loading: true, error: null, all }))
    try {
      const listing = await loadNotices(ctx, all ? undefined : 'open')
      setState({ loading: false, notices: listing.notices, error: null, all })
    } catch (error) {
      setState({ loading: false, notices: [], error: error.message ?? String(error), all })
    }
  }, [ctx])
  useEffect(() => {
    refresh(false)
    return ctx.setInterval(() => refresh(showAll.current), POLL_MS)
  }, [ctx, refresh])
  const count = openCount(state.notices)
  return jsxs('div', { className: 'gents-inbox', children: [
    jsxs('header', { className: 'inbox-header', children: [
      jsx('h2', { children: count ? `Inbox (${count} open)` : 'Inbox' }),
      jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => refresh(!state.all), children: state.all ? 'Open only' : 'Show all' }),
      jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => refresh(state.all), children: 'Refresh' }),
    ] }),
    state.error ? jsx('div', { className: 'inbox-error', children: state.error }) : null,
    !state.error && !state.loading && state.notices.length === 0 ? jsx('div', { className: 'inbox-empty', children: state.all ? 'No notices on this runtime.' : 'Nothing open.' }) : null,
    jsx('ul', { className: 'inbox-list', children: state.notices.map((notice) => jsx(NoticeRow, { ctx, notice }, notice.notice_id)) }),
  ] })
}

export default {
  id: 'inbox',
  name: 'Inbox',
  description: 'Notices Agents filed: what finished, what failed and what needs a look.',
  defaultEnabled: true,
  notifications: [{ kind: 'notice', label: 'New notices', description: 'A notice an Agent filed in the inbox of the selected runtime.' }],
  register(ctx) {
    ctx.registerMany([
      { id: 'nav', area: NAV_AREA, order: 55, data: { id: 'inbox:nav', label: 'Inbox', icon: 'list', to: { name: 'plugin', pluginId: 'inbox' }, placement: 'primary', order: 55 } },
      { id: 'page', area: PLUGIN_PAGE_AREA, render: () => jsx(InboxPage, { ctx }) },
    ])
    notifyNew(ctx)
    ctx.setInterval(() => notifyNew(ctx), POLL_MS)
  },
}
