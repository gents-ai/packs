import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { after, test } from 'node:test'
import { fileURLToPath } from 'node:url'

const script = fileURLToPath(new URL('../scripts/verify-review.mjs', import.meta.url))
const cwd = mkdtempSync(join(tmpdir(), 'review-proof-'))
after(() => rmSync(cwd, { recursive: true, force: true }))
const sha = text => createHash('sha256').update(text).digest('hex')
const git = (...args) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim()
const write = (path, text) => writeFileSync(join(cwd, path), text)

git('init', '-q', '--object-format=sha1')
git('config', 'user.email', 'test@example.com')
git('config', 'user.name', 'Test')
git('config', 'commit.gpgSign', 'false')
git('config', 'core.hooksPath', '/dev/null')
function commit(message) {
  git('add', '-A')
  git('commit', '-qm', message)
  return git('rev-parse', 'HEAD')
}

write('gone', 'old')
write('changed', 'before')
const base = commit('base')
write('changed', 'after')
unlinkSync(join(cwd, 'gone'))
write('📄', 'new')
write('高', 'other')
const head = commit('reviewed')
const blob = (rev, path) => git('rev-parse', rev + ':' + path)
// Unicode scalar order differs from JavaScript's UTF-16 string order here.
const files = sha([
  ['modified', 'changed', blob(base, 'changed'), blob(head, 'changed')],
  ['removed', 'gone', blob(base, 'gone'), ''],
  ['added', '高', '', blob(head, '高')],
  ['added', '📄', '', blob(head, '📄')],
].flat().join('\0') + '\0')
// Same fixture as the reviewer's Rust manifest test.
assert.equal(files, '3685b14ff240884ee96dcba45faae3268c44e8f4aadebaf431ff8e074ba57e11')
const record = sha('private review')
const text = 'First paragraph.\n\nSecond paragraph.'
const url = 'https://github.com/example/project/pull/12#pullrequestreview-34'
const submitted = '2026-12-18T00:00:00Z'
const author = 'reviewer'
const other = '1'.repeat(40)
function reviewBody(options) {
  const revision = options.head ?? head
  const summary = text + '\n\nLocal review · revision `' + revision + '` · record SHA-256 `' + record + '`'
  return [summary + '\n\n<!-- gents-review-v1', options.base ?? base, revision,
    record, options.files ?? files, sha(summary), '-->'].join(' ').replaceAll('\n', '\r\n')
}

// Only these two reads can succeed. No real GitHub request is made.
writeFileSync(join(cwd, 'gh'), [
  '#!/bin/sh',
  'test "$1 $2 $3" = "api --hostname github.com" || exit 1',
  'case "$4" in',
  '  repos/example/project/pulls/12/reviews/34) printf %s "$REVIEW" ;;',
  '  graphql) test "$8" = "id=R123" && printf %s "$GRAPH" ;;',
  '  *) exit 1 ;;',
  'esac',
].join('\n'), { mode: 0o700 })

function check(options = {}) {
  const commit = options.head ?? head
  const body = options.body ?? reviewBody(options)
  const review = {
    node_id: 'R123', user: { login: author }, state: 'COMMENTED', submitted_at: submitted,
    commit_id: commit, html_url: url, body, ...options.review,
  }
  const node = {
    url, body, author: { login: author }, commit: { oid: commit }, submittedAt: submitted,
    pullRequest: { headRefOid: commit, baseRefOid: base, baseRefName: 'main', ...options.pr },
    lastEditedAt: null, ...options.node,
  }
  const args = options.args ?? [url, author, commit, record]
  const result = spawnSync(process.execPath, [script, ...args], {
    cwd, encoding: 'utf8', env: {
      ...process.env, PATH: cwd + ':' + process.env.PATH,
      REVIEW: JSON.stringify(review), GRAPH: JSON.stringify({ data: { node } }),
    },
  })
  assert.ifError(result.error)
  if (options.reject) {
    assert.equal(result.status, 1, result.stdout)
    assert.match(result.stderr, options.reject)
    assert.equal(result.stdout, '')
  } else {
    assert.equal(result.status, 0, result.stderr)
  }
  return result.stdout
}

test('matches the GitHub submission and local Git blobs, with an optional independent digest', () => {
  assert.match(check(), /Matched supplied record digest/)
  assert.match(check({ args: [url, author, head] }), /not independently checked/)
})

test('requires an exact GitHub review permalink and pinned identity', () => {
  for (const bad of [
    url.replace('github.com', 'github.com.evil.example'), url.replace('github.com', 'github.com@evil.example'),
    url.replace('project', '..'), url + '?query', url.replace('/12#', '/12/../13#'), url.replace('https:', 'http:'),
  ]) check({ args: [bad, author, head], reject: /Usage/ })
  check({ args: [url, 'different', head], reject: /author/ })
  check({ args: [url, author, other], reject: /different commit/ })
  check({ args: [url, author, head, sha('wrong')], reject: /record digest mismatch/ })
})

test('rejects stale, unpublished, edited or inconsistent GitHub evidence', () => {
  check({ review: { html_url: url + '0' }, reject: /link mismatch/ })
  check({ review: { submitted_at: null }, reject: /submission time/ })
  check({ review: { state: 'PENDING' }, reject: /active submission/ })
  check({ node: { lastEditedAt: submitted }, reject: /edited/ })
  check({ node: { lastEditedAt: undefined }, reject: /edit history/ })
  check({ node: { body: 'replaced' }, reject: /metadata changed/ })
  check({ pr: { headRefOid: other }, reject: /moved/ })
})

test('checks the final marker, exact text, changed files and merge base', () => {
  const body = reviewBody({})
  for (const bad of ['', body + '\r\nmore', body + '\r\n' + body, body.replaceAll(record, 'abc')]) {
    check({ body: bad, reject: /receipt/ })
  }
  check({ body: body.replace('First', 'Edited'), reject: /body digest/ })
  check({ body: body.replaceAll(head, other), reject: /revision/ })
  check({ base: other, reject: /merge base/ })
  check({ files: sha('wrong'), reject: /file digest/ })
  check({ pr: { baseRefOid: other }, reject: /refs\/heads\/main and refs\/pull\/12\/head/ })
})

test('rejects malformed UTF-8 paths rather than folding them to the replacement character', () => {
  // Construct the Git object directly so this works on UTF-8-only filesystems.
  const input = Buffer.concat([Buffer.from('100644 blob ' + blob(head, 'changed') + '\t'), Buffer.from([0xff, 0])])
  const tree = execFileSync('git', ['mktree', '-z'], { cwd, input, encoding: 'utf8' }).trim()
  const badHead = git('commit-tree', tree, '-p', head, '-m', 'invalid path')
  check({ head: badHead, reject: /UTF-8/ })
})

test('refuses links and other unsupported Git modes', () => {
  symlinkSync('changed', join(cwd, 'alias'))
  git('add', 'alias')
  git('commit', '-qm', 'link')
  check({ head: git('rev-parse', 'HEAD'), reject: /Unsupported file type/ })
})
