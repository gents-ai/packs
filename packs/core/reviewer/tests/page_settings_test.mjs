import assert from 'node:assert/strict'
import test from 'node:test'
import { page } from './page_logic.mjs'
const { SPEC, buildConfig, defaults, fromInput, globalFields, parseConfig, repoDefaults, settingsArgs, toInput, validate, validRepo } = page

const refused = (config, why) => {
  const r = validate(config)
  assert.equal(r.ok, false, JSON.stringify(config))
  assert.ok(r.error.includes(why), `${r.error} lacks ${why}`)
  return r
}

test('empty config is valid and fills every default', () => {
  const r = validate({})
  assert.ok(r.ok)
  assert.equal(r.values.check_minutes, 5)
  assert.equal(r.values.min_confidence, 0.7)
  assert.deepEqual(r.repos, [])
})

test('every spec default is itself valid', () => {
  for (const f of globalFields()) assert.ok(validate({ [f.key]: f.default }).ok, f.key)
  assert.ok(validate({ repos: [repoDefaults('a/b')] }).ok)
})

test('repository names are lowercased and take defaults', () => {
  const r = validate({ repos: [{ name: 'Octo/Repo' }] })
  assert.equal(r.repos[0].name, 'octo/repo')
  assert.equal(r.repos[0].scope, 'requested+mine')
  assert.ok(r.repos[0].rule_files.includes('AGENTS.md'))
})

test('unknown key', () => refused({ auto_approve: true }, 'unknown setting auto_approve'))
test('unknown repository key', () => refused({ repos: [{ name: 'a/b', post_as: 'owner' }] }, 'unknown setting repos.a/b.post_as'))
test('wrong type: text for an int', () => refused({ check_minutes: '5' }, 'check_minutes must be a whole number'))
test('wrong type: fraction for an int', () => refused({ check_minutes: 5.5 }, 'must be a whole number'))
test('wrong type: bool', () => refused({ auto_post: 'yes' }, 'auto_post must be true or false'))
test('wrong type: list', () => refused({ skip_labels: 'x' }, 'skip_labels must be a list'))
test('out of range int', () => refused({ check_minutes: 0 }, 'check_minutes must be between 1 and 60'))
test('out of range number', () => refused({ min_confidence: 1.5 }, 'min_confidence must be between'))
test('enum', () => refused({ request_changes_when: 'always' }, 'must be one of blockers, never'))
test('repository enum', () => refused({ repos: [{ name: 'a/b', autopost: 'yes' }] }, 'must be one of off, own, all'))
test('team without org', () => refused({ trusted_author_teams: ['core'] }, 'trusted_author_teams needs trusted_author_org'))
test('repository team without org', () => refused({ repos: [{ name: 'a/b', trusted_author_teams: ['core'] }] }, 'trusted_author_teams for a/b needs trusted_author_org'))
test('exception repo not owned by org', () =>
  refused({ trusted_author_org: 'acme', repos: [{ name: 'other/x', review_author_exceptions: [{ number: 1, login: 'bob' }] }] }, 'owned by trusted_author_org'))
test('exception repo owned by org is accepted', () =>
  assert.ok(validate({ trusted_author_org: 'Acme', repos: [{ name: 'acme/x', review_author_exceptions: [{ number: 1, login: 'bob' }] }] }).ok))
test('bad exception entries', () => {
  refused({ trusted_author_org: 'acme', repos: [{ name: 'acme/x', review_author_exceptions: [{ number: 0, login: 'bob' }] }] }, 'needs a pull request number')
  refused({ trusted_author_org: 'acme', repos: [{ name: 'acme/x', review_author_exceptions: [{ number: 1, login: 'b b' }] }] }, 'needs a GitHub login')
  refused({ trusted_author_org: 'acme', repos: [{ name: 'acme/x', review_author_exceptions: [{ number: 1, login: 'b', x: 1 }] }] }, 'take only number and login')
  refused({ trusted_author_org: 'acme', repos: [{ name: 'acme/x', review_author_exceptions: [{ number: 1, login: 'b' }, { number: 1, login: 'B' }] }] }, 'twice')
})
test('slice_max above max_changed', () => refused({ max_changed_lines: 500, slice_max_changed_lines: 600 }, 'slice_max_changed_lines cannot be above max_changed_lines'))
test('too many repositories', () => refused({ repos: Array.from({ length: SPEC.max_repos + 1 }, (_, i) => ({ name: `o/r${i}` })) }, `at most ${SPEC.max_repos}`))
test('bad repository name', () => {
  refused({ repos: [{ name: '../etc' }] }, 'is not owner/name')
  for (const name of ['a', 'a/', '-a/b', 'a/..', 'a/b c', 'a/b/c']) assert.equal(validRepo(name), false, name)
  assert.ok(validRepo('Octo-1/repo.name_x'))
})
test('repository without a name', () => refused({ repos: [{ scope: 'all' }] }, 'needs a name'))
test('duplicate repository', () => refused({ repos: [{ name: 'a/b' }, { name: 'A/B' }] }, 'listed twice'))
test('duplicate list item, case-insensitively', () => refused({ skip_authors: ['bob', 'Bob'] }, 'names an item twice'))
test('bad path in rule files', () => refused({ repos: [{ name: 'a/b', rule_files: ['../secret'] }] }, 'not a valid path'))
test('bad team and login items', () => {
  refused({ trusted_author_org: 'acme', trusted_author_teams: ['Core'] }, 'not a valid team')
  refused({ skip_authors: ['-bob'] }, 'not a valid login')
  refused({ trusted_author_org: 'not a login' }, 'is not a GitHub login')
})
test('too long text and too many items', () => {
  refused({ repos: [{ name: 'a/b', notes: 'x'.repeat(4001) }] }, 'longer than 4000')
  refused({ skip_labels: Array.from({ length: 21 }, (_, i) => `l${i}`) }, 'more than 20 items')
})
test('config must be an object', () => {
  refused([1], 'must be a JSON object')
  refused({ repos: {} }, 'repos must be a list')
})
test('every problem is reported against its field', () => {
  const r = validate({ check_minutes: 0, nope: 1, repos: [{ name: 'a/b', scope: 'x' }] })
  assert.deepEqual(Object.keys(r.errors).sort(), ['check_minutes', 'nope', 'repos.0.scope'])
})

test('defaults round-trip: an empty build stores only repos', () => {
  const r = validate({})
  assert.deepEqual(buildConfig(r.values, r.repos), { repos: [] })
})

test('round-trip keeps changed values and drops defaults', () => {
  const config = { check_minutes: 10, skip_labels: ['x'], repos: [{ name: 'acme/api', scope: 'all', notes: 'n' }] }
  const parsed = parseConfig(JSON.stringify(config))
  assert.ok(parsed.ok)
  assert.deepEqual(buildConfig(parsed.values, parsed.repos), config)
  assert.deepEqual(buildConfig({ ...defaults(), check_minutes: 5 }, [repoDefaults('a/b')]), { repos: [{ name: 'a/b' }] })
})

test('parseConfig never throws on malformed text', () => {
  for (const text of ['{oops', 'null', '42', '"x"']) {
    const r = parseConfig(text)
    assert.equal(r.ok, false)
    assert.equal(r.values.check_minutes, 5)
  }
  assert.ok(parseConfig('').ok)
  assert.ok(parseConfig(undefined).ok)
})

test('form text converts to typed values and back', () => {
  const f = (key) => globalFields().find((x) => x.key === key)
  const repoField = (key) => SPEC.repo_fields.find((x) => x.key === key)
  assert.equal(fromInput(f('check_minutes'), ' 7 '), 7)
  assert.equal(fromInput(f('check_minutes'), 'abc'), 'abc')
  assert.equal(fromInput(f('min_confidence'), '0.8'), 0.8)
  assert.deepEqual(fromInput(f('skip_labels'), 'a\n\n b \n'), ['a', 'b'])
  assert.deepEqual(fromInput(repoField('review_author_exceptions'), '12:bob\nbad'), [{ number: 12, login: 'bob' }, { line: 'bad' }])
  assert.equal(toInput(repoField('review_author_exceptions'), [{ number: 12, login: 'bob' }]), '12:bob')
  assert.equal(toInput(f('skip_labels'), ['a', 'b']), 'a\nb')
  refused({ trusted_author_org: 'acme', repos: [{ name: 'acme/x', review_author_exceptions: [{ line: 'bad' }] }] }, 'take only number and login')
})

test('settingsArgs saves valid settings as the upsert expects', () => {
  const now = new Date('2026-12-01T00:00:00Z')
  const r = settingsArgs({ enabled: true, values: { ...defaults(), auto_post: true }, repos: [repoDefaults('acme/api')] }, now)
  assert.ok(r.ok)
  assert.deepEqual(r.args, { settings_id: 'default', enabled: true, config: '{"auto_post":true,"repos":[{"name":"acme/api"}]}', updated_at: now.toISOString() })
})

test('settingsArgs refuses invalid settings', () => {
  const r = settingsArgs({ enabled: true, values: { ...defaults(), check_minutes: 99 }, repos: [] })
  assert.equal(r.ok, false)
  assert.match(r.error, /check_minutes/)
  assert.equal(r.args, undefined)
})
