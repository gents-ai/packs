import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Fact,
  Group,
  Input,
  LastUpdated,
  NAV_AREA,
  PLUGIN_PAGE_AREA,
  Page,
  Row,
  ScrollArea,
  StackedRow,
  Switch,
  Tabs,
  Textarea,
  toast,
  useQuery,
} from '@gents/ux-sdk'
import { useEffect, useMemo, useState } from 'react'
import { jsx, jsxs } from 'react/jsx-runtime'

const SURFACE = 'reviewer'
const SETTINGS_ID = 'default'
const IN_FLIGHT = ['queued', 'verifying']
const POSTABLE = ['draft', 'approved', 'failed']

export function parseRepos(text) {
  const seen = []
  for (const entry of String(text ?? '').split(/[\s,]+/)) {
    const repo = entry.trim().replace(/\/+$/, '').toLowerCase()
    if (repo && !seen.includes(repo)) seen.push(repo)
  }
  return seen
}

export function validRepo(repo) {
  return /^[a-z0-9][a-z0-9-]{0,38}\/[a-z0-9._-]{1,100}$/.test(repo) && !/\/\.{1,2}$/.test(repo)
}

export function rail(target) {
  if (target.pr_state !== 'open') return null
  if (IN_FLIGHT.includes(target.stage)) return 'reviewing'
  if (target.stage === 'reviewed' && target.reviewed_sha === target.head_sha) return 'reviewed'
  return 'to_review'
}

export function statusLine(settings, check, events) {
  if (!settings) return { tone: 'outline', text: 'Not set up: add repositories below and turn the reviewer on.' }
  if (!settings.enabled) return { tone: 'outline', text: 'Off: no discovery and no reviews.' }
  const repos = parseRepos(settings.repos).filter(validRepo)
  if (repos.length === 0) return { tone: 'yellow', text: 'On, but no repository is allowlisted.' }
  const failure = events.find((e) => e.level === 'error' && e.action !== 'sync')
  if (check?.level === 'error') return { tone: 'destructive', text: check.message }
  if (failure && (!check || failure.at >= check.checked_at)) return { tone: 'destructive', text: failure.message }
  if (!check) return { tone: 'secondary', text: 'On: waiting for the first check.' }
  return { tone: check.level === 'info' ? 'success' : 'yellow', text: `On. Last check ${when(check.checked_at)}: ${check.message}` }
}

function when(value) {
  const time = Date.parse(value ?? '')
  if (!Number.isFinite(time)) return 'never'
  const seconds = Math.max(0, Math.round((Date.now() - time) / 1000))
  if (seconds < 60) return `${seconds}s ago`
  const minutes = Math.floor(seconds / 60)
  if (minutes < 60) return `${minutes}m ago`
  const hours = Math.floor(minutes / 60)
  return hours < 48 ? `${hours}h ago` : new Date(time).toLocaleDateString()
}

function rows(query) {
  return Array.isArray(query.data?.results) ? query.data.results : []
}

function newest(list, key) {
  return [...list].sort((a, b) => String(b[key] ?? '').localeCompare(String(a[key] ?? '')))
}

async function send(ctx, action, fields = {}) {
  const at = new Date().toISOString()
  const id = `${action}:page:${Date.now()}:${Math.random().toString(36).slice(2, 8)}`
  await ctx.data.call(SURFACE, 'send_command', {
    command_id: id,
    chain_id: id,
    action,
    target_id: fields.target_id ?? '',
    draft_id: fields.draft_id ?? '',
    origin: 'page',
    requested_at: at,
    payload: '',
  })
}

function settingsArgs(current, change) {
  const merged = {
    enabled: false,
    repos: '',
    auto_post: false,
    max_reviews: 2,
    daily_post_limit: 10,
    check_minutes: 5,
    ...(current ?? {}),
    ...change,
  }
  return {
    settings_id: SETTINGS_ID,
    enabled: Boolean(merged.enabled),
    repos: String(merged.repos ?? ''),
    auto_post: Boolean(merged.auto_post),
    max_reviews: Math.min(5, Math.max(1, Number(merged.max_reviews) || 2)),
    daily_post_limit: Math.min(50, Math.max(0, Number(merged.daily_post_limit) || 0)),
    check_minutes: Math.min(60, Math.max(1, Number(merged.check_minutes) || 5)),
    updated_at: new Date().toISOString(),
  }
}

function stageBadge(target) {
  const variants = { queued: 'secondary', verifying: 'brand', reviewed: 'success', failed: 'destructive', closed: 'outline' }
  return jsx(Badge, { variant: variants[target.stage] ?? 'outline', children: target.stage || 'idle' })
}

function TargetList({ targets, selected, onSelect, empty }) {
  if (targets.length === 0) return jsx(EmptyState, { title: 'Nothing here', message: empty })
  return jsx(ScrollArea, {
    style: { maxHeight: 360 },
    children: jsx('div', {
      style: { display: 'flex', flexDirection: 'column', gap: 4 },
      children: targets.map((t) =>
        jsxs(Button, {
          variant: t.target_id === selected ? 'secondary' : 'ghost',
          onClick: () => onSelect(t.target_id),
          style: { justifyContent: 'space-between', height: 'auto', padding: '6px 10px', textAlign: 'left' },
          children: [
            jsxs('span', {
              style: { display: 'flex', flexDirection: 'column', minWidth: 0 },
              children: [
                jsx('span', { style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }, children: t.title || t.target_id }),
                jsx('span', { style: { color: 'var(--text-muted)', fontSize: 12 }, children: `${t.target_id} by ${t.author || 'unknown'}${t.stage_note ? ` · ${t.stage_note}` : ''}` }),
              ],
            }),
            stageBadge(t),
          ],
        }, t.target_id),
      ),
    }),
  })
}

function Finding({ finding }) {
  const variant = finding.severity === 'blocker' ? 'destructive' : finding.severity === 'nit' ? 'outline' : 'yellow'
  return jsxs('div', {
    style: { borderTop: '1px solid var(--border)', padding: '8px 0', display: 'flex', flexDirection: 'column', gap: 4 },
    children: [
      jsxs('div', {
        style: { display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' },
        children: [
          jsx(Badge, { variant, children: finding.severity }),
          jsx(Fact, { mono: true, children: `${finding.path}:${finding.start_line ? `${finding.start_line}-` : ''}${finding.line}` }),
          jsx('strong', { children: finding.title }),
        ],
      }),
      jsx('div', { style: { whiteSpace: 'pre-wrap', color: 'var(--text)', fontSize: 13 }, children: finding.body }),
    ],
  })
}

function Dossier({ ctx, target, drafts, onDone }) {
  const [busy, setBusy] = useState(false)
  const draft = newest(drafts.filter((d) => d.target_id === target.target_id), 'created_at')[0] ?? null
  const findings = useMemo(() => {
    try {
      return draft?.findings ? JSON.parse(draft.findings) : []
    } catch {
      return []
    }
  }, [draft?.findings])

  async function act(action, fields, message) {
    setBusy(true)
    try {
      await send(ctx, action, fields)
      toast.success(message)
      onDone()
    } catch (error) {
      toast.error(String(error?.message ?? error))
    } finally {
      setBusy(false)
    }
  }

  const current = draft && draft.head_sha === target.head_sha
  const canPost = draft && current && POSTABLE.includes(draft.status)
  return jsxs(Group, {
    title: target.title || target.target_id,
    action: jsx(Button, {
      size: 'sm',
      variant: 'ghost',
      disabled: !target.url,
      onClick: () => ctx.os?.openExternal?.(target.url),
      children: 'Open on GitHub',
    }),
    children: [
      jsx(Row, { label: 'Pull request', description: `by ${target.author || 'unknown'} into ${target.base_ref || 'base'}`, children: jsx(Fact, { mono: true, children: target.target_id }) }),
      jsx(Row, { label: 'Stage', description: target.stage_note || '', children: stageBadge(target) }),
      jsx(Row, { label: 'Head', children: jsx(Fact, { mono: true, title: target.head_sha, children: String(target.head_sha ?? '').slice(0, 12) }) }),
      draft
        ? jsx(Row, {
            label: 'Draft',
            description: current ? `${draft.findings_count ?? 0} points, ${draft.blockers_count ?? 0} blocking; would post as ${draft.event === 'REQUEST_CHANGES' ? 'request changes' : 'comment'}` : 'written for an older head',
            children: jsx(Badge, { variant: draft.status === 'posted' ? 'success' : draft.status === 'failed' ? 'destructive' : 'outline', children: draft.status }),
          })
        : jsx(Row, { label: 'Draft', description: 'No draft yet', children: null }),
      draft?.error ? jsx(Row, { label: 'Last error', description: draft.error, children: null }) : null,
      draft?.posted_url
        ? jsx(Row, { label: 'Posted', children: jsx(Button, { size: 'sm', variant: 'link', onClick: () => ctx.os?.openExternal?.(draft.posted_url), children: 'View review' }) })
        : null,
      jsx(Row, {
        label: 'Actions',
        children: jsxs('div', {
          style: { display: 'flex', gap: 8, flexWrap: 'wrap', justifyContent: 'flex-end' },
          children: [
            jsx(Button, { size: 'sm', variant: 'brand', disabled: busy || !canPost, onClick: () => act('post', { target_id: target.target_id, draft_id: draft.draft_id }, 'Posting the review'), children: 'Post' }),
            jsx(Button, { size: 'sm', variant: 'outline', disabled: busy || !draft || !POSTABLE.includes(draft.status), onClick: () => act('discard', { target_id: target.target_id, draft_id: draft.draft_id }, 'Draft discarded'), children: 'Discard' }),
            jsx(Button, { size: 'sm', variant: 'outline', disabled: busy || IN_FLIGHT.includes(target.stage) || target.pr_state !== 'open', onClick: () => act('rereview', { target_id: target.target_id }, 'Queued for review'), children: 'Re-review' }),
          ],
        }),
      }),
      draft
        ? jsx(StackedRow, {
            label: 'Summary',
            children: jsx('div', { style: { whiteSpace: 'pre-wrap', fontSize: 13, color: 'var(--text)' }, children: draft.body }),
          })
        : null,
      findings.length
        ? jsx(StackedRow, { label: 'Inline comments', children: jsx('div', { children: findings.map((f, i) => jsx(Finding, { finding: f }, i)) }) })
        : null,
    ],
  })
}

function SettingsForm({ ctx, settings, onSaved }) {
  const [repos, setRepos] = useState(settings?.repos ?? '')
  const [autoPost, setAutoPost] = useState(Boolean(settings?.auto_post))
  const [maxReviews, setMaxReviews] = useState(String(settings?.max_reviews ?? 2))
  const [dailyLimit, setDailyLimit] = useState(String(settings?.daily_post_limit ?? 10))
  const [minutes, setMinutes] = useState(String(settings?.check_minutes ?? 5))
  const [saving, setSaving] = useState(false)
  useEffect(() => {
    setRepos(settings?.repos ?? '')
    setAutoPost(Boolean(settings?.auto_post))
    setMaxReviews(String(settings?.max_reviews ?? 2))
    setDailyLimit(String(settings?.daily_post_limit ?? 10))
    setMinutes(String(settings?.check_minutes ?? 5))
  }, [settings?.updated_at])

  const invalid = parseRepos(repos).filter((r) => !validRepo(r))
  async function save() {
    setSaving(true)
    try {
      await ctx.data.call(SURFACE, 'save_settings', settingsArgs(settings, { repos: parseRepos(repos).filter(validRepo).join('\n'), auto_post: autoPost, max_reviews: maxReviews, daily_post_limit: dailyLimit, check_minutes: minutes }))
      toast.success('Settings saved')
      onSaved()
    } catch (error) {
      toast.error(String(error?.message ?? error))
    } finally {
      setSaving(false)
    }
  }

  return jsxs(Group, {
    title: 'Settings',
    action: jsx(Button, { size: 'sm', disabled: saving, onClick: save, children: saving ? 'Saving' : 'Save' }),
    children: [
      jsx(StackedRow, {
        label: 'Repositories',
        description: 'One owner/name per line. Only these are read and reviewed.',
        error: invalid.length ? `Not a repository name: ${invalid.join(', ')}` : undefined,
        children: jsx(Textarea, { value: repos, rows: 4, placeholder: 'owner/name', onChange: (e) => setRepos(e.target.value) }),
      }),
      jsx(Row, {
        label: 'Post drafts automatically',
        description: 'Drafts whose points all sit on changed lines are posted as comments, within the daily limit.',
        children: jsx(Switch, { checked: autoPost, onCheckedChange: setAutoPost }),
      }),
      jsx(Row, { label: 'Reviews at a time', description: '1 to 5; also the most started per check.', children: jsx(Input, { type: 'number', value: maxReviews, onChange: (e) => setMaxReviews(e.target.value), style: { width: 80 } }) }),
      jsx(Row, { label: 'Check every', description: 'Minutes between discovery checks while on, 1 to 60.', children: jsx(Input, { type: 'number', value: minutes, onChange: (e) => setMinutes(e.target.value), style: { width: 80 } }) }),
      jsx(Row, { label: 'Automatic posts per day', description: '0 to 50.', children: jsx(Input, { type: 'number', value: dailyLimit, onChange: (e) => setDailyLimit(e.target.value), style: { width: 80 } }) }),
    ],
  })
}

function ReviewerPage({ ctx }) {
  const settingsQ = useQuery(ctx, SURFACE, 'get_settings', { args: { settings_id: SETTINGS_ID }, intervalMs: 30_000 })
  const statusQ = useQuery(ctx, SURFACE, 'get_status', { args: { status_id: 'github' }, intervalMs: 15_000 })
  const targetsQ = useQuery(ctx, SURFACE, 'list_targets', { pages: 'all', intervalMs: 15_000 })
  const draftsQ = useQuery(ctx, SURFACE, 'list_drafts', { pages: 'all', intervalMs: 15_000 })
  const eventsQ = useQuery(ctx, SURFACE, 'list_events', { pages: 'all', intervalMs: 15_000 })
  const [selected, setSelected] = useState(null)
  const [tab, setTab] = useState('to_review')
  const [toggling, setToggling] = useState(false)

  const settings = rows(settingsQ).find((s) => s.settings_id === SETTINGS_ID) ?? null
  const allowed = parseRepos(settings?.repos).filter(validRepo)
  const targets = newest(rows(targetsQ).filter((t) => allowed.includes(t.repo)), 'pr_updated_at')
  const drafts = rows(draftsQ)
  const events = newest(rows(eventsQ), 'at')
  const status = statusLine(settings, rows(statusQ)[0] ?? null, events)
  const lists = { to_review: [], reviewing: [], reviewed: [] }
  for (const t of targets) {
    const r = rail(t)
    if (r) lists[r].push(t)
  }
  const target = targets.find((t) => t.target_id === selected) ?? null
  const refresh = () => {
    settingsQ.refresh()
    statusQ.refresh()
    targetsQ.refresh()
    draftsQ.refresh()
    eventsQ.refresh()
  }

  async function toggle(on) {
    setToggling(true)
    try {
      await ctx.data.call(SURFACE, 'save_settings', settingsArgs(settings, { enabled: on }))
      toast.success(on ? 'Reviewer on' : 'Reviewer off')
      refresh()
    } catch (error) {
      toast.error(String(error?.message ?? error))
    } finally {
      setToggling(false)
    }
  }

  async function checkNow() {
    try {
      await send(ctx, 'sync')
      toast.success('Checking pull requests')
    } catch (error) {
      toast.error(String(error?.message ?? error))
    }
  }

  const error = settingsQ.error || statusQ.error || targetsQ.error || draftsQ.error || eventsQ.error
  const tabItem = (value, label, empty) => ({
    value,
    label: `${label} (${lists[value].length})`,
    content: jsx(TargetList, { targets: lists[value], selected, onSelect: setSelected, empty }),
  })

  return jsxs(Page, {
    title: 'Reviewer',
    description: 'Pull-request review drafts for the repositories you allowlist. Nothing is posted until you say so.',
    actions: jsxs('div', {
      style: { display: 'flex', gap: 8, alignItems: 'center' },
      children: [
        jsx('span', { style: { color: 'var(--text-muted)', fontSize: 13 }, children: settings?.enabled ? 'On' : 'Off' }),
        jsx(Switch, { checked: Boolean(settings?.enabled), disabled: toggling, onCheckedChange: toggle }),
        jsx(Button, { size: 'sm', variant: 'outline', disabled: !settings?.enabled, onClick: checkNow, children: 'Check now' }),
        jsx(LastUpdated, { at: targetsQ.updatedAt, loading: targetsQ.loading }),
      ],
    }),
    children: [
      jsx(Row, { label: 'Status', description: status.text, children: jsx(Badge, { variant: status.tone, children: settings?.enabled ? 'On' : 'Off' }) }),
      error ? jsx(ErrorState, { message: error, onRetry: refresh }) : null,
      jsx(Tabs, {
        value: tab,
        onChange: setTab,
        items: [
          tabItem('to_review', 'To review', 'Open pull requests waiting for a review appear here.'),
          tabItem('reviewing', 'Reviewing', 'Reviews in progress appear here.'),
          tabItem('reviewed', 'Reviewed', 'Pull requests with a draft for their current head appear here.'),
        ],
      }),
      target ? jsx(Dossier, { ctx, target, drafts, onDone: refresh }) : null,
      jsx(SettingsForm, { ctx, settings, onSaved: refresh }),
      jsx(Group, {
        title: 'Activity',
        children: events.length
          ? events.slice(0, 12).map((e) =>
              jsx(Row, {
                label: `${e.action}${e.target_id ? ` ${e.target_id}` : ''}`,
                description: e.message,
                children: jsxs('span', { style: { color: e.level === 'error' ? 'var(--destructive)' : 'var(--text-muted)', fontSize: 12 }, children: [when(e.at)] }),
              }, e.event_id),
            )
          : jsx(EmptyState, { title: 'No activity yet' }),
      }),
    ],
  })
}

export default {
  id: 'reviewer',
  name: 'Reviewer',
  description: 'Pull-request review drafts, posted only when you approve them.',
  register(ctx) {
    ctx.registerMany([
      {
        id: 'nav',
        area: NAV_AREA,
        order: 58,
        data: { id: 'reviewer:nav', label: 'Reviewer', icon: 'check', to: { name: 'plugin', pluginId: 'reviewer' }, placement: 'footer', order: 58 },
      },
      { id: 'page', area: PLUGIN_PAGE_AREA, render: () => jsx(ReviewerPage, { ctx }) },
    ])
  },
}
