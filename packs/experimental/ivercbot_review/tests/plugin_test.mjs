import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const PACK = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const read = (file) => readFile(path.join(PACK, file), 'utf8')

async function loadPlugin() {
  let source = await read('ux/review/plugin.js')
  source = source.replace(
    /import\s*\{[\s\S]*?\}\s*from\s*['"]@gents\/ux-sdk['"]/,
    "const Badge = null, Button = null, ErrorState = null, Group = null, LastUpdated = null, NAV_AREA = 'nav', PLUGIN_PAGE_AREA = 'plugin.pages', Page = null, Row = null, useQuery = null",
  )
  source = source.replace(
    "import { jsx, jsxs } from 'react/jsx-runtime'",
    'const jsx = null, jsxs = null',
  )
  return import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`)
}

const flush = () => new Promise((resolve) => setImmediate(resolve))

function context(nodeDid) {
  let selected = nodeDid
  const calls = []
  const additions = []
  const timers = []
  const events = []
  const disposers = []
  return {
    calls,
    additions,
    timers,
    events,
    disposers,
    setNode(value) { selected = value },
    ctx: {
      data: {
        nodeDid,
        supportsExpectedNode: true,
        async call(...args) {
          calls.push(args)
          return { kind: 'upsert', output: {} }
        },
      },
      shell: { selectedDeployment: () => ({ nodeDid: selected }) },
      registerMany(items) { additions.push(...items) },
      setInterval(fn) { timers.push(fn); return () => {} },
      onEvent(type, fn) { events.push([type, fn]); return () => {} },
      onDispose(fn) { disposers.push(fn) },
    },
  }
}

test('the pack manifest, surface, page grants and schema agree', async () => {
  const manifest = JSON.parse(await read('manifest.json'))
  const config = JSON.parse(await read('pack_config.json'))
  const schema = await read('schemas/reviewer_presence.graphql')
  const source = await read('ux/review/plugin.js')

  assert.equal(manifest.name, 'ivercbot_review')
  assert.equal(manifest.namespace, 'gents')
  assert.equal(manifest.kind, undefined)
  assert.equal(manifest.ux, undefined)
  assert.equal(new Set(manifest.assets).size, manifest.assets.length)
  for (const asset of manifest.assets) await assert.doesNotReject(read(asset))
  for (const schemaPath of manifest.schemas) assert.ok(manifest.assets.includes(schemaPath))

  const surface = config.datastore_tool_surfaces.find((item) => item.surface_id === 'ivercbot_review')
  assert.ok(surface)
  assert.deepEqual(surface.entries.map((entry) => [entry.kind, entry.tool_name]), [
    ['query', 'get_presence'],
    ['upsert', 'set_presence'],
  ])
  assert.deepEqual(surface.entries[1].key_fields, ['presence_id', 'node_did'])
  for (const field of ['presence_id', 'node_did', 'active', 'heartbeat_at', 'pack_version']) {
    assert.match(schema, new RegExp(`^\\s*${field}:`, 'm'))
  }
  assert.match(schema, /^\s*presence_id: String @index$/m)
  assert.match(schema, /^\s*node_did: String @index$/m)

  assert.equal(config.pages.length, 1)
  const page = config.pages[0]
  assert.equal(page.page_id, 'ivercbot_review')
  assert.equal(page.module, './ux/review/plugin.js')
  assert.equal(page.css, undefined)
  assert.deepEqual(page.data, [{ surface: 'ivercbot_review', tools: ['get_presence', 'set_presence'] }])
  assert.deepEqual(new Set(page.data[0].tools), new Set(surface.entries.map((entry) => entry.tool_name)))
  assert.match(source, /defaultEnabled: false/)
  assert.match(source, new RegExp(`const PACK_VERSION = '${manifest.version.replaceAll('.', '\\.')}'`))
})

test('the page module uses only allowed imports and neutral copy', async () => {
  const source = await read('ux/review/plugin.js')
  const syntax = spawnSync(process.execPath, ['--check', path.join(PACK, 'ux', 'review', 'plugin.js')], { encoding: 'utf8' })
  assert.equal(syntax.status, 0, syntax.stderr)
  const imports = [...source.matchAll(/from\s+['"]([^'"]+)['"]/g)].map((match) => match[1])
  assert.deepEqual(new Set(imports), new Set(['@gents/ux-sdk', 'react/jsx-runtime']))
  assert.doesNotMatch(source, /#[0-9a-f]{3,8}\b|\b(?:rgb|rgba|hsl|hsla)\s*\(/i)

  const copyFiles = ['README.md', 'manifest.json', 'pack_config.json', 'schemas/reviewer_presence.graphql', 'ux/review/plugin.js']
  const copy = (await Promise.all(copyFiles.map(read))).join('\n')
  const term = (...parts) => parts.join('')
  const blocked = [term('a', 'i'), term('a', '.', 'i', '.'), term('assist', 'ant'), term('mod', 'el'), term('l', 'lm')]
  assert.doesNotMatch(copy, new RegExp(`\\b(?:${blocked.join('|')})\\b`, 'i'))
})

test('presence helpers pin the node and judge heartbeat freshness', async () => {
  const { presenceArgs, heartbeatAge, isPresenceActive, nodeOf } = await loadPlugin()
  const node = 'did:key:zLocal'
  const at = Date.parse('2026-12-17T12:00:00.000Z')
  const row = (overrides = {}) => ({
    presence_id: 'ivercbot_review', node_did: node, active: true,
    heartbeat_at: new Date(at - 10_000).toISOString(), pack_version: '0.1.0', ...overrides,
  })

  assert.deepEqual(presenceArgs(node), { presence_id: 'ivercbot_review', node_did: node })
  assert.deepEqual(presenceArgs(null), { presence_id: 'ivercbot_review' })
  assert.equal(nodeOf({ shell: { selectedDeployment: () => ({ nodeDid: 'did:key:selected' }) }, data: { nodeDid: 'did:key:data' } }), 'did:key:selected')
  assert.equal(nodeOf({ shell: { selectedDeployment: () => null }, data: { nodeDid: 'did:key:data' } }), 'did:key:data')
  assert.equal(heartbeatAge(row().heartbeat_at, at), '10s ago')
  assert.equal(heartbeatAge(new Date(at - 125_000).toISOString(), at), '2m ago')
  assert.equal(heartbeatAge(new Date(at - 2 * 60 * 60 * 1000).toISOString(), at), '2h ago')
  assert.equal(heartbeatAge('not-a-time', at), 'No heartbeat yet')
  assert.equal(isPresenceActive(row(), at), true)
  assert.equal(isPresenceActive(row({ active: false }), at), false)
  assert.equal(isPresenceActive(row({ heartbeat_at: new Date(at - 121_000).toISOString() }), at), false)
  assert.equal(isPresenceActive(row({ heartbeat_at: new Date(at + 121_000).toISOString() }), at), false)
})

test('the plugin registers the page, writes presence and clears it on disposal', async () => {
  const { default: plugin } = await loadPlugin()
  const fixture = context('did:key:a')
  plugin.register(fixture.ctx)
  await flush()

  assert.deepEqual(fixture.additions.map((item) => [item.id, item.area]), [
    ['nav', 'nav'],
    ['page', 'plugin.pages'],
  ])
  assert.equal(fixture.calls.length, 1)
  assert.deepEqual(fixture.calls[0].slice(0, 2), ['ivercbot_review', 'set_presence'])
  assert.equal(fixture.calls[0][2].active, true)
  assert.equal(fixture.calls[0][2].node_did, 'did:key:a')
  assert.equal(fixture.calls[0][3], 'did:key:a')
  assert.deepEqual(fixture.events.map(([type]) => type), ['shell-changed', 'data-node-available'])

  fixture.setNode('did:key:b')
  fixture.timers[0]()
  await flush()
  assert.equal(fixture.calls.length, 3)
  assert.equal(fixture.calls[1][2].active, false)
  assert.equal(fixture.calls[1][3], 'did:key:a')
  assert.equal(fixture.calls[2][2].active, true)
  assert.equal(fixture.calls[2][3], 'did:key:b')

  fixture.disposers[0]()
  await flush()
  assert.equal(fixture.calls.length, 4)
  assert.equal(fixture.calls[3][2].active, false)
  assert.equal(fixture.calls[3][3], 'did:key:b')
  fixture.timers[0]()
  await flush()
  assert.equal(fixture.calls.length, 4)
})
