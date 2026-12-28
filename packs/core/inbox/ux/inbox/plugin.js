import { Badge, Button, EmptyState, ErrorState, Hint, Input, LoadingState, NAV_AREA, PLUGIN_PAGE_AREA, Page, Tabs } from '@gents/ux-sdk'
import { useCallback, useEffect, useRef, useState } from 'react'
import { jsx, jsxs } from 'react/jsx-runtime'

const SURFACE = 'inbox-page'
const LIST = 'list_notices'
const LIST_ACTIONS = 'list_actions'
const ACT = 'act_on_notice'
const FIELDS = ['notice_id', 'key', 'kind', 'title', 'summary', 'status', 'agent_did', 'session_id', 'expires_at', 'created_at', 'updated_at']
const ACTION_FIELDS = ['notice_id', 'action', 'status', 'created_at']
/* core questions put to the person reading the page: listed here, answered in their session */
const QUESTIONS = 'list_questions'
const QUESTION_FIELDS = ['title', 'question', 'status', 'asker_did', 'session_id', 'created_at', 'updated_at']
const PAGE_SIZE = 200
const MAX_ROWS = 5000
const STATUS_ORDER = { open: 0, acknowledged: 1, dismissed: 2, expired: 3 }
const SEEN_KEY = 'seen'
const POLL_MS = 60000
/** how often an open page reads again: a question answered elsewhere, in a
    session or another window, leaves the page within this time */
const PAGE_POLL_MS = 10000
const PENDING_POLL_MS = 3000

/* the core mailbox's triage, less "Needs a decision": a notice never asks */
const TRIAGE = [
  { key: 'wrong', label: 'Went wrong', kinds: ['failed'] },
  { key: 'look', label: 'Worth a look', kinds: ['flag'] },
  { key: 'done', label: 'Done', kinds: ['finished'] },
]
const KIND = {
  failed: { label: 'Failed', tone: 'destructive' },
  flag: { label: 'Flag' },
  finished: { label: 'Finished' },
}
const QUESTION_KIND = { label: 'Question', glyph: 'question' }
const ACTION = {
  acknowledge: { label: 'Acknowledge', hint: 'Mark it seen; it stays in the inbox', pending: 'Acknowledging…' },
  dismiss: { label: 'Dismiss', hint: 'Take it out of the inbox', pending: 'Dismissing…' },
}

const UNKNOWN_AGENT = 'Unknown agent'
const REFUSED_DETAIL = "The runtime does not accept this app's credentials. Request access again with the node's address, then ask its owner to approve; this app reconnects by itself once they do."
const CONNECTION = {
  connected: { reason: 'connected', detail: 'The authenticated runtime connection is ready.' },
  noEndpoint: { reason: 'no_endpoint', detail: 'This node has no runtime endpoint this app can connect to.' },
  refused: { reason: 'refused', detail: REFUSED_DETAIL },
  disconnected: { reason: 'disconnected', detail: 'The runtime connection was lost; reconnecting.' },
}
const CONNECTING = { reason: 'connecting', detail: 'Waiting for the authenticated runtime connection.' }

function boundNode(ctx) {
  if (!ctx.data.supportsExpectedNode) throw new Error('Update Gents to read the inbox safely when switching runtimes.')
  const node = ctx.shell.selectedDeployment()?.nodeDid
  if (!node) throw new Error('Select a runtime to read its inbox.')
  return node
}

/* every page of one query, on `node` only */
async function readAll(ctx, node, tool, args) {
  const rows = []
  let offset = 0
  for (;;) {
    const result = await ctx.data.call(SURFACE, tool, { ...args, offset, limit: PAGE_SIZE }, node)
    if (ctx.shell.selectedDeployment()?.nodeDid !== node) throw new Error('The selected runtime changed while loading the inbox.')
    if (result?.kind !== 'query' || !Array.isArray(result.output?.results)) throw new Error('The inbox is unavailable.')
    const out = result.output
    const cut = new Set((out.field_recovery ?? []).map((recovery) => recovery.row))
    out.results.forEach((row, index) => rows.push(cut.has(index) ? { ...row, cut: true } : row))
    if (out.next_offset == null) return rows
    if (!Number.isInteger(out.next_offset) || out.next_offset <= offset || out.next_offset > MAX_ROWS) throw new Error('The inbox could not be paged safely.')
    offset = out.next_offset
  }
}

export async function loadNotices(ctx, status) {
  const node = boundNode(ctx)
  const rows = await readAll(ctx, node, LIST, { fields: FIELDS, ...(status ? { status } : {}) })
  return { node, notices: sortNotices(rows) }
}

/** The open core questions put to the person reading the page, on `node`,
    newest first, each with the prompt it asks when that can be read. */
export async function loadQuestions(ctx, node) {
  const rows = await readAll(ctx, node, QUESTIONS, { fields: QUESTION_FIELDS, status: 'open' })
  return sortQuestions(rows.map((row) => ({ ...row, prompt: questionPrompt(row) })))
}

/** What the page shows: the open and acknowledged notices of the selected
    runtime, the actions on them its actor has not applied yet, and the open
    questions put to the reader. A runtime that refuses the question query,
    or has no questions at all (an older Gents), still shows its notices:
    `questionsUnavailable` says so. */
export async function loadInbox(ctx) {
  const node = boundNode(ctx)
  const open = await readAll(ctx, node, LIST, { fields: FIELDS, status: 'open' })
  const seen = await readAll(ctx, node, LIST, { fields: FIELDS, status: 'acknowledged' })
  const actions = await readAll(ctx, node, LIST_ACTIONS, { fields: ACTION_FIELDS, status: 'pending' })
  let questions = []
  let questionsUnavailable = false
  try {
    questions = await loadQuestions(ctx, node)
  } catch (error) {
    if (ctx.shell.selectedDeployment()?.nodeDid !== node) throw new Error('The selected runtime changed while loading the inbox.')
    questionsUnavailable = true
  }
  return { node, notices: sortNotices([...open, ...seen]), actions, questions, questionsUnavailable }
}

const createdAt = (row) => Date.parse(row.created_at ?? '') || 0
const newestFirst = (a, b) => createdAt(b) - createdAt(a) || String(a.notice_id).localeCompare(String(b.notice_id))

export function sortNotices(rows) {
  const rank = (row) => STATUS_ORDER[row.status] ?? 4
  return [...rows].sort((a, b) => rank(a) - rank(b) || newestFirst(a, b))
}

export function sortQuestions(rows) {
  return [...rows].sort((a, b) => createdAt(b) - createdAt(a) || String(a.title ?? '').localeCompare(String(b.title ?? '')))
}

/** The prompt a core question asks, read from its `question` JSON; null when
    it does not parse or has no prompt, and the row shows its title alone. */
export function questionPrompt(row) {
  if (typeof row?.question !== 'string') return null
  let parsed
  try {
    parsed = JSON.parse(row.question)
  } catch {
    return null
  }
  const prompt = parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed.prompt : null
  return typeof prompt === 'string' && prompt.trim() ? prompt.trim() : null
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

/** The greeting, by the hour. Late at night it is a plain hello: "Good
    night" reads as a goodbye. */
export function greeting(hour) {
  if (hour >= 5 && hour < 12) return 'Good morning'
  if (hour >= 12 && hour < 18) return 'Good afternoon'
  if (hour >= 18 && hour < 23) return 'Good evening'
  return 'Hello'
}

const triageOf = (kind) => TRIAGE.find((group) => group.kinds.includes(kind))?.key ?? 'look'

/** The notices by what they need, worst first, newest first in each group;
    a group with nothing in it is left out. */
export function triage(rows) {
  return TRIAGE.map((group) => ({
    key: group.key,
    label: group.label,
    items: rows.filter((row) => triageOf(row.kind) === group.key).sort(newestFirst),
  })).filter((group) => group.items.length > 0)
}

/** What is still open, worst first, in a few words: "2 need an answer · 1
    went wrong · 2 worth a look", or "All caught up". A finished notice waits
    on no one. */
export function waiting(groups, questions = 0) {
  const count = (key) => groups.find((group) => group.key === key)?.items.filter((row) => row.status === 'open').length ?? 0
  const said = [[questions, questions === 1 ? 'needs an answer' : 'need an answer'], [count('wrong'), 'went wrong'], [count('look'), 'worth a look']]
    .filter(([n]) => n > 0)
    .map(([n, what]) => `${n} ${what}`)
  return said.length ? said.join(' · ') : 'All caught up'
}

export function matches(row, query) {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return [row.title, row.summary, row.key, row.notice_id, row.prompt]
    .filter((text) => typeof text === 'string' && text)
    .some((text) => text.toLowerCase().includes(q))
}

export function ago(iso, now) {
  if (!iso) return ''
  const time = Date.parse(iso)
  if (!Number.isFinite(time)) return ''
  const mins = Math.round((now - time) / 60000)
  if (mins < 1) return 'now'
  if (mins < 60) return `${mins}m`
  if (mins < 1440) return `${Math.round(mins / 60)}h`
  if (mins < 7 * 1440) return `${Math.round(mins / 1440)}d`
  return new Date(time).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

function connectionLine(name, reason) {
  switch (reason) {
    case 'connected': return `Connected to ${name}`
    case 'connecting': return `Connecting to ${name}`
    case 'disconnected': return `Reconnecting to ${name}`
    case 'refused': return `${name} doesn’t accept this app`
    case 'no_endpoint': return `${name} has no address`
    default: return name
  }
}

/** How the selected runtime's connection stands, or null when the page has
    nothing to say: connected, or still connecting with notices to show. A
    shell that does not report the connection says nothing either. */
export function connectionState(deployment, hasData) {
  if (!deployment || !('runtimeConnection' in deployment) || deployment.runtimeConnection === 'connected') return null
  const status = CONNECTION[deployment.runtimeConnection] ?? CONNECTING
  const name = deployment.node?.displayName ?? deployment.label ?? 'this runtime'
  const said = { line: connectionLine(name, status.reason), detail: status.detail }
  if (status.reason === 'connecting') return hasData ? null : { kind: 'loading', ...said }
  return { kind: hasData ? 'stale' : 'unavailable', ...said }
}

/** The filing Agent's name as the runtime lists it; one it does not list
    keeps the end of its DID. */
export function agentName(agentDid, deployment) {
  const agents = Array.isArray(deployment?.agents) ? deployment.agents : []
  const agent = agentDid ? agents.find((candidate) => candidate?.agentDid === agentDid) : null
  if (agent?.displayName) return agent.displayName
  return agentDid ? `${UNKNOWN_AGENT} …${agentDid.slice(-6)}` : UNKNOWN_AGENT
}

/** The title of the session a row came from, as the runtime lists it;
    "Session" for one it does not list, and null for a row without one. */
export function sessionTitle(sessionId, deployment) {
  if (typeof sessionId !== 'string' || !sessionId) return null
  const sessions = Array.isArray(deployment?.sessions) ? deployment.sessions : []
  const title = sessions.find((candidate) => candidate?.sessionId === sessionId)?.title
  return typeof title === 'string' && title.trim() ? title.trim() : 'Session'
}

/** The letter that stands for an Agent beside its rows. */
export function initial(name) {
  const letter = String(name ?? '').trim().charAt(0)
  return letter ? letter.toUpperCase() : '?'
}

export function actionsFor(notice) {
  if (notice.status === 'open') return ['acknowledge', 'dismiss']
  if (notice.status === 'acknowledged') return ['dismiss']
  return []
}

/** Asks the runtime's inbox actor to acknowledge or dismiss `notice`: a
    pending NoticeAction on `node`, the runtime the notice was read from. */
export async function act(ctx, node, notice, action, now = Date.now()) {
  if (!ctx.data.supportsExpectedNode) throw new Error('Update Gents to change the inbox safely when switching runtimes.')
  if (!actionsFor(notice).includes(action)) throw new Error(`The notice is already ${notice.status}.`)
  const args = { notice_id: notice.notice_id, action, status: 'pending', created_at: new Date(now).toISOString() }
  const result = await ctx.data.call(SURFACE, ACT, args, node)
  if (result?.kind !== 'create') throw new Error('The action was not recorded.')
}

/** notice id -> the action still waiting on it. An action waits while it
    would still change its notice; once the notice moves on it is done. */
export function pendingActions(notices, actions) {
  const byId = new Map(notices.map((row) => [row.notice_id, row]))
  const pending = new Map()
  for (const action of actions) {
    const notice = byId.get(action.notice_id)
    if (notice && !pending.has(notice.notice_id) && actionsFor(notice).includes(action.action)) pending.set(notice.notice_id, action.action)
  }
  return pending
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

/* small line drawings on a 24 grid, stroked in the text colour */
const GLYPHS = {
  question: ['M7.64 7.5a4.5 4.5 0 0 1 8.74 1.5c0 3-4.5 4.5-4.5 4.5', 'M12 19.5h.01'],
  search: ['M11 3a8 8 0 1 0 0 16a8 8 0 1 0 0-16', 'm21 21-4.3-4.3'],
}

function Glyph({ name, className }) {
  return jsx('svg', {
    'aria-hidden': true,
    className,
    viewBox: '0 0 24 24',
    fill: 'none',
    stroke: 'currentColor',
    strokeWidth: 2,
    strokeLinecap: 'round',
    strokeLinejoin: 'round',
    children: GLYPHS[name].map((d) => jsx('path', { d }, d)),
  })
}

function fullTime(iso) {
  const time = Date.parse(iso ?? '')
  return Number.isFinite(time) ? new Date(time).toLocaleString() : undefined
}

function Count({ n }) {
  return jsx('span', { className: 'inbox-count', children: n })
}

function RowActions({ notice, pending, onAct }) {
  if (pending) return jsx(Badge, { variant: 'outline', children: ACTION[pending].pending })
  return actionsFor(notice).map((action) => jsx(Hint, {
    label: ACTION[action].hint,
    children: jsx(Button, { size: 'xs', variant: 'ghost', 'aria-label': `${ACTION[action].label} ${notice.title ?? notice.notice_id}`, onClick: () => onAct(notice, action), children: ACTION[action].label }),
  }, action))
}

/** A row that opens its session: the whole row is the link, by pointer or by
    Enter and Space, and buttons inside it keep their own clicks. */
export function rowLink(ctx, route, label) {
  if (!route) return {}
  const open = () => ctx.shell.navigate(route)
  return {
    role: 'link',
    tabIndex: 0,
    'aria-label': label,
    onClick: (event) => { if (!event.target.closest('button')) open() },
    onKeyDown: (event) => {
      if (event.target !== event.currentTarget) return
      if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); open() }
    },
  }
}

/** One row, laid out as the desktop's Mailbox rows were: who sent it, the
    title, then its kind, the sender's name and the session it came from,
    and the time at the end. `side` sits under the time; `hint` shows over
    the title. */
function Row({ ctx, className, route, label, fresh, sender, title, hint, kind, from, summary, note, error, time, side }) {
  return jsxs('li', { className: `inbox-row ${className}${route ? ' inbox-link' : ''}`, ...rowLink(ctx, route, label), children: [
    fresh ? jsx('span', { role: 'img', 'aria-label': 'New', className: 'inbox-new' }) : null,
    jsx('span', { 'aria-hidden': true, className: 'inbox-avatar', children: initial(sender) }),
    jsxs('div', { className: 'inbox-row-main', children: [
      jsx('span', { className: 'inbox-title', title: hint ?? undefined, children: title }),
      jsxs('div', { className: 'inbox-meta', children: [
        kind.glyph ? jsx(Glyph, { name: kind.glyph, className: 'inbox-glyph' }) : null,
        jsx('span', { className: kind.tone ? `inbox-kind inbox-kind-${kind.tone}` : 'inbox-kind', children: kind.label }),
        note ? jsx('span', { children: note }) : null,
        jsx('span', { 'aria-hidden': true, children: '·' }),
        jsx('span', { className: 'inbox-sender', children: sender }),
        from ? jsx('span', { 'aria-hidden': true, children: '·' }) : null,
        from ? jsx('span', { className: 'inbox-from', children: from }) : null,
      ] }),
      summary ? jsx('p', { className: 'inbox-summary', children: summary }) : null,
      error ? jsx('p', { role: 'alert', className: 'inbox-row-error', children: error }) : null,
    ] }),
    jsxs('div', { className: 'inbox-row-side', children: [time, side] }),
  ] })
}

function NoticeRow({ ctx, notice, now, deployment, pending, error, onAct }) {
  const title = notice.title ?? notice.key ?? notice.notice_id
  const expires = fullTime(notice.expires_at)
  return jsx(Row, {
    ctx,
    className: `inbox-${notice.status ?? 'unknown'}`,
    route: sessionRoute(notice),
    label: `Open the session of ${title}`,
    fresh: notice.status === 'open',
    sender: agentName(notice.agent_did, deployment),
    title,
    kind: KIND[notice.kind] ?? { label: notice.kind ?? 'Notice' },
    note: notice.status === 'acknowledged' ? 'Seen' : null,
    from: sessionTitle(notice.session_id, deployment),
    summary: notice.summary ? (notice.cut ? `${notice.summary}…` : notice.summary) : null,
    error,
    time: jsx('time', { className: 'inbox-time', dateTime: notice.created_at, title: [fullTime(notice.created_at), expires ? `expires ${expires}` : null].filter(Boolean).join(' · ') || undefined, children: ago(notice.created_at, now) }, 'time'),
    side: jsx('div', { className: pending ? 'inbox-row-actions inbox-pending' : 'inbox-row-actions', children: jsx(RowActions, { notice, pending, onAct }) }, 'side'),
  })
}

function NoticeList({ rows, ...rest }) {
  return jsx('ul', { className: 'inbox-list', children: rows.map((notice) => jsx(NoticeRow, { notice, pending: rest.pending.get(notice.notice_id), error: rest.errors[notice.notice_id], ...rest }, notice.notice_id)) })
}

function QuestionRow({ ctx, question, now, deployment }) {
  const route = sessionRoute(question)
  const title = question.title ?? 'Question'
  return jsx(Row, {
    ctx,
    className: 'inbox-open inbox-question',
    route,
    label: `Open the session to answer ${title}`,
    sender: agentName(question.asker_did, deployment),
    title,
    kind: QUESTION_KIND,
    from: sessionTitle(question.session_id, deployment),
    hint: question.prompt,
    time: jsx('time', { className: 'inbox-time', dateTime: question.created_at, title: fullTime(question.created_at), children: ago(question.created_at, now) }, 'time'),
  })
}

/** The open questions put to the reader, above the notices. Each opens the
    session that asked it, where it is answered; the page answers nothing. */
function Questions({ ctx, rows, unavailable, now, deployment }) {
  if (unavailable) return jsx('p', { className: 'inbox-quiet', children: 'Open questions are not listed for this runtime.' })
  if (rows.length === 0) return null
  return jsxs('section', { className: 'inbox-questions', 'aria-label': 'Needs an answer', children: [
    jsxs('h2', { className: 'inbox-section-title', children: ['Needs an answer', jsx(Count, { n: rows.length })] }),
    jsx('ul', { className: 'inbox-list', children: rows.map((question, index) => jsx(QuestionRow, { ctx, question, now, deployment }, `${question.session_id ?? ''}:${question.created_at ?? ''}:${question.title ?? ''}:${index}`)) }),
  ] })
}

function Welcome({ ctx }) {
  return jsx(EmptyState, {
    title: 'Nothing needs your attention',
    message: 'When an Agent asks you something, finishes or fails work, or flags something for you, it shows up here. To give an Agent new work, start a session.',
    action: jsx(Button, { variant: 'brand', onClick: () => ctx.shell.navigate({ name: 'session', sessionId: null }), children: 'Start a session' }),
  })
}

function InboxPage({ ctx }) {
  const [state, setState] = useState({ loading: true, node: null, notices: [], actions: [], questions: [], questionsUnavailable: false, error: null })
  const [mine, setMine] = useState([])
  const [errors, setErrors] = useState({})
  const [query, setQuery] = useState(null)
  const [tab, setTab] = useState('all')
  const [now, setNow] = useState(() => Date.now())
  const busy = useRef(false)
  const refresh = useCallback(async () => {
    if (busy.current) return
    busy.current = true
    setNow(Date.now())
    try {
      const inbox = await loadInbox(ctx)
      setState({ loading: false, ...inbox, error: null })
      setMine((actions) => actions.filter((action) => action.node === inbox.node && pendingActions(inbox.notices, [action]).size > 0))
    } catch (error) {
      setState((prev) => ({ ...prev, loading: false, error: error.message ?? String(error) }))
    } finally {
      busy.current = false
    }
  }, [ctx])
  useEffect(() => {
    refresh()
    return ctx.setInterval(refresh, PAGE_POLL_MS)
  }, [ctx, refresh])
  const pending = pendingActions(state.notices, [...state.actions, ...mine.filter((action) => action.node === state.node)])
  useEffect(() => (pending.size > 0 ? ctx.setInterval(refresh, PENDING_POLL_MS) : undefined), [ctx, refresh, pending.size > 0])
  const onAct = useCallback(async (notice, action) => {
    const node = state.node
    setErrors((prev) => ({ ...prev, [notice.notice_id]: undefined }))
    setMine((actions) => [...actions, { node, notice_id: notice.notice_id, action }])
    try {
      await act(ctx, node, notice, action)
    } catch (error) {
      setMine((actions) => actions.filter((entry) => !(entry.node === node && entry.notice_id === notice.notice_id && entry.action === action)))
      setErrors((prev) => ({ ...prev, [notice.notice_id]: `Could not ${action}: ${error.message ?? String(error)}` }))
    }
  }, [ctx, state.node])

  const deployment = ctx.shell.selectedDeployment()
  const items = state.notices
  const connection = connectionState(deployment, items.length + state.questions.length > 0)
  if (items.length === 0 && state.questions.length === 0) {
    let body
    if (connection && connection.kind === 'loading') body = jsx(LoadingState, { label: `${connection.line}…` })
    else if (connection) body = jsx(EmptyState, { title: connection.line, message: connection.detail })
    else if (state.error) body = jsx(ErrorState, { title: 'Could not load the inbox', message: state.error, onRetry: refresh })
    else if (state.loading) body = jsx(LoadingState, { label: 'Loading the inbox' })
    else body = jsx(Welcome, { ctx })
    return jsxs(Page, { title: 'Inbox', children: [body, state.questionsUnavailable ? jsx(Questions, { ctx, rows: [], unavailable: true }) : null] })
  }

  const questions = state.questions.filter((row) => matches(row, query ?? ''))
  const searched = items.filter((row) => matches(row, query ?? ''))
  const groups = triage(searched)
  const list = { ctx, now, deployment, pending, errors, onAct }
  const content = (rows) => {
    if (searched.length === 0 && questions.length === 0) return jsxs('p', { className: 'inbox-quiet', children: ['Nothing matches. ', jsx(Button, { size: 'xs', variant: 'link', onClick: () => setQuery(null), children: 'Clear the search' })] })
    if (rows.length === 0) return jsx('p', { className: 'inbox-quiet', children: 'Nothing here.' })
    return jsx(NoticeList, { rows, ...list })
  }
  const tabs = [
    { value: 'all', label: jsxs('span', { children: ['All ', jsx(Count, { n: searched.length })] }), content: content(groups.flatMap((group) => group.items)) },
    ...TRIAGE.map((group) => {
      const rows = groups.find((found) => found.key === group.key)?.items ?? []
      return { value: group.key, label: jsxs('span', { children: [group.label, ' ', jsx(Count, { n: rows.length })] }), content: content(rows) }
    }),
  ]
  return jsx(Page, {
    title: greeting(new Date(now).getHours()),
    description: jsxs('span', { className: 'inbox-summary-line', children: [
      waiting(triage(items), state.questions.length),
      connection?.kind === 'stale' ? jsx('span', { role: 'status', className: 'inbox-stale', children: `${connection.line}. This may be out of date.` }) : null,
    ] }),
    actions: jsx(Hint, { label: 'Search', children: jsx(Button, { size: 'icon-sm', variant: 'ghost', 'aria-label': 'Search', 'aria-expanded': query !== null, onClick: () => setQuery(query === null ? '' : null), children: jsx(Glyph, { name: 'search', className: 'inbox-search-glyph' }) }) }),
    children: [
      query !== null ? jsxs('div', { className: 'inbox-search', children: [
        jsx(Input, { autoFocus: true, value: query, placeholder: 'Search titles, summaries, keys', 'aria-label': 'Search the inbox', onChange: (event) => setQuery(event.target.value), onKeyDown: (event) => { if (event.key === 'Escape') setQuery(null) } }),
        jsx(Button, { size: 'sm', variant: 'ghost', onClick: () => setQuery(null), children: 'Clear' }),
      ] }, 'search') : null,
      state.error ? jsx(ErrorState, { title: 'Could not refresh the inbox', message: state.error, onRetry: refresh }, 'error') : null,
      jsx(Questions, { ctx, rows: questions, unavailable: state.questionsUnavailable, now, deployment }, 'questions'),
      items.length > 0 ? jsx(Tabs, { items: tabs, value: tab, onChange: setTab }, 'tabs') : questions.length === 0 ? jsx('div', { children: content([]) }, 'nothing') : null,
    ],
  })
}

export default {
  id: 'inbox',
  name: 'Inbox',
  description: 'Questions put to you and notices Agents filed: what needs an answer, what finished, what failed and what needs a look.',
  defaultEnabled: true,
  notifications: [{ kind: 'notice', label: 'New notices', description: 'A notice an Agent filed in the inbox of the selected runtime.' }],
  register(ctx) {
    ctx.registerMany([
      { id: 'nav', area: NAV_AREA, order: 55, data: { id: 'inbox:nav', label: 'Inbox', icon: 'inbox', to: { name: 'plugin', pluginId: 'inbox' }, placement: 'primary', order: 55 } },
      { id: 'page', area: PLUGIN_PAGE_AREA, render: () => jsx(InboxPage, { ctx }) },
    ])
    notifyNew(ctx)
    ctx.setInterval(() => notifyNew(ctx), POLL_MS)
  },
}
