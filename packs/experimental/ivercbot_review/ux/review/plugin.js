import {
  Badge,
  Button,
  ErrorState,
  Group,
  LastUpdated,
  NAV_AREA,
  PLUGIN_PAGE_AREA,
  Page,
  Row,
  useQuery,
} from '@gents/ux-sdk'
import { jsx, jsxs } from 'react/jsx-runtime'

const SURFACE = 'ivercbot_review'
const PRESENCE_ID = 'ivercbot_review'
const PACK_VERSION = '0.1.0'
const HEARTBEAT_MS = 30_000
const STALE_MS = 120_000
const FUTURE_SKEW_MS = 120_000

const now = () => new Date().toISOString()

export function nodeOf(ctx) {
  return ctx?.shell?.selectedDeployment?.()?.nodeDid ?? ctx?.data?.nodeDid ?? null
}

export function presenceArgs(nodeDid) {
  return nodeDid
    ? { presence_id: PRESENCE_ID, node_did: nodeDid }
    : { presence_id: PRESENCE_ID }
}

export function heartbeatAge(value, at = Date.now()) {
  const time = Date.parse(value ?? '')
  if (!Number.isFinite(time)) return 'No heartbeat yet'
  const seconds = Math.max(0, Math.round((at - time) / 1000))
  if (seconds < 60) return `${seconds}s ago`
  const minutes = Math.floor(seconds / 60)
  return minutes < 60 ? `${minutes}m ago` : `${Math.floor(minutes / 60)}h ago`
}

export function isPresenceActive(record, at = Date.now()) {
  const time = Date.parse(record?.heartbeat_at ?? '')
  const age = at - time
  return record?.active === true && Number.isFinite(time) && age <= STALE_MS && age >= -FUTURE_SKEW_MS
}

async function writePresence(ctx, nodeDid, active) {
  if (!ctx.data.supportsExpectedNode) return false
  await ctx.data.call(SURFACE, 'set_presence', {
    presence_id: PRESENCE_ID,
    node_did: nodeDid,
    active,
    heartbeat_at: now(),
    pack_version: PACK_VERSION,
  }, nodeDid)
  return true
}

function ReviewPage({ ctx }) {
  const nodeDid = nodeOf(ctx)
  const query = useQuery(ctx, SURFACE, 'get_presence', {
    args: presenceArgs(nodeDid),
    intervalMs: 15_000,
  })
  const rows = Array.isArray(query.data?.results) ? query.data.results : []
  const record = nodeDid
    ? rows.find((row) => row.presence_id === PRESENCE_ID && row.node_did === nodeDid)
    : null
  const active = isPresenceActive(record)

  return jsxs(Page, {
    title: 'Review',
    description: 'Local pull-request review presence.',
    actions: jsx(Button, {
      size: 'sm',
      variant: 'ghost',
      onClick: query.refresh,
      disabled: query.loading,
      children: query.loading ? 'Refreshing' : 'Refresh',
    }),
    children: [
      jsxs(Group, {
        title: 'Local review',
        children: [
          jsx(Row, {
            label: 'Status',
            description: active ? 'Active on this Mac' : 'No active heartbeat',
            children: jsx(Badge, {
              variant: active ? 'success' : 'outline',
              children: active ? 'On' : 'Off',
            }),
          }),
          jsx(Row, {
            label: 'Heartbeat',
            children: jsx('span', { children: heartbeatAge(record?.heartbeat_at) }),
          }),
          jsx(Row, {
            label: 'Pack',
            children: jsx('span', { children: record?.pack_version ?? PACK_VERSION }),
          }),
          jsx(Row, {
            label: 'Updated',
            children: jsx(LastUpdated, { at: query.updatedAt, loading: query.loading }),
          }),
        ],
      }),
      query.error ? jsx(ErrorState, { message: query.error, onRetry: query.refresh }) : null,
    ],
  })
}

export default {
  id: 'ivercbot_review',
  name: 'Review',
  description: 'Local pull-request review presence.',
  defaultEnabled: false,
  register(ctx) {
    let stopped = false
    let activeNode = null
    let writing = false

    async function sync() {
      if (stopped || writing) return
      const nodeDid = nodeOf(ctx)
      if (!nodeDid || !ctx.data.supportsExpectedNode) return
      writing = true
      try {
        if (activeNode && activeNode !== nodeDid) {
          if (!(await writePresence(ctx, activeNode, false))) return
          activeNode = null
        }
        if (await writePresence(ctx, nodeDid, true)) activeNode = nodeDid
      } catch {
        // The next heartbeat retries and the page remains readable.
      } finally {
        writing = false
      }
    }

    ctx.registerMany([
      {
        id: 'nav',
        area: NAV_AREA,
        order: 58,
        data: {
          id: 'ivercbot_review:nav',
          label: 'Review',
          icon: 'check',
          to: { name: 'plugin', pluginId: 'ivercbot_review' },
          placement: 'footer',
          order: 58,
        },
      },
      {
        id: 'page',
        area: PLUGIN_PAGE_AREA,
        render: () => jsx(ReviewPage, { ctx }),
      },
    ])

    void sync()
    const stopBeat = ctx.setInterval(() => { void sync() }, HEARTBEAT_MS)
    const stopShell = ctx.onEvent('shell-changed', () => { void sync() })
    const stopData = ctx.onEvent('data-node-available', () => { void sync() })

    ctx.onDispose(() => {
      stopped = true
      stopBeat?.()
      stopShell?.()
      stopData?.()
      const nodeDid = activeNode
      activeNode = null
      if (nodeDid) void writePresence(ctx, nodeDid, false).catch(() => null)
    })
  },
}
