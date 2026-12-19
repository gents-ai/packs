#!/usr/bin/env node
// Run in a checkout containing the pull request's base and head history.
// GitHub supplies authorship and edit history. Local Git supplies the blobs.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'

const permalink = /^https:\/\/github\.com\/([A-Za-z0-9][A-Za-z0-9-]{0,38})\/([A-Za-z0-9_.-]{1,100})\/pull\/([1-9]\d*)#pullrequestreview-([1-9]\d*)$/
const marker = /^<!-- gents-review-v1 ([a-f0-9]{40}) ([a-f0-9]{40}) ([a-f0-9]{64}) ([a-f0-9]{64}) ([a-f0-9]{64}) -->$/
const oid = /^(?!0{40}$)[a-f0-9]{40}$/
const zero = '0'.repeat(40)
const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })

function requireMatch(condition, message) {
  if (!condition) throw new Error(message)
}

function run(command, args, failure) {
  let output
  try {
    output = execFileSync(command, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 30_000,
      maxBuffer: 8 * 1024 * 1024,
    })
  } catch {
    throw new Error(failure)
  }
  try {
    return utf8.decode(output)
  } catch {
    throw new Error('Expected UTF-8 Git paths and GitHub responses.')
  }
}

function github(...args) {
  const raw = run('gh', ['api', '--hostname', 'github.com', ...args],
    'Could not read the review. Check gh authentication and repository access.')
  try {
    return JSON.parse(raw)
  } catch {
    throw new Error('Invalid GitHub response.')
  }
}

// REST identifies the numeric review in the permalink. GraphQL also exposes
// whether its author edited it, even if they later restored the original text.
function readReview(url, repo, number, id, author, head) {
  const review = github('repos/' + repo + '/pulls/' + number + '/reviews/' + id)
  requireMatch(review?.html_url === url && typeof review.node_id === 'string' && review.node_id, 'Review link mismatch.')
  requireMatch(review.user?.login === author, 'Unexpected GitHub author.')
  requireMatch(review.commit_id === head, 'Review is for a different commit.')
  requireMatch(['COMMENTED', 'CHANGES_REQUESTED'].includes(review.state), 'Review is not an active submission.')
  requireMatch(typeof review.body === 'string' && typeof review.submitted_at === 'string'
    && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/.test(review.submitted_at)
    && Number.isFinite(Date.parse(review.submitted_at)), 'Missing review body or submission time.')

  const query = 'query($id: ID!) { node(id: $id) { ... on PullRequestReview { url body submittedAt lastEditedAt author { login } commit { oid } pullRequest { headRefOid baseRefOid baseRefName } } } }'
  const response = github('graphql', '-f', 'query=' + query, '-f', 'id=' + review.node_id)
  const node = response?.data?.node
  requireMatch(!response?.errors && node?.url === url && node.author?.login === author
    && node.commit?.oid === head && node.body === review.body && node.submittedAt === review.submitted_at,
    'GitHub review metadata changed or could not be confirmed.')
  requireMatch(node.lastEditedAt === null, 'Review was edited or edit history is unavailable.')
  const pr = node.pullRequest
  requireMatch(pr?.headRefOid === head, 'The pull request has moved since the review.')
  requireMatch(typeof pr.baseRefOid === 'string' && oid.test(pr.baseRefOid) && typeof pr.baseRefName === 'string' && pr.baseRefName, 'Missing PR base.')
  return { body: review.body.replaceAll('\r\n', '\n'), submitted: review.submitted_at, pr }
}

function changedFiles(raw) {
  const parts = raw.split('\0')
  requireMatch(parts.pop() === '' && parts.length >= 2 && parts.length <= 600 && parts.length % 2 === 0,
    'Expected 1 to 300 changed files.')
  const files = new Map()
  const regular = mode => mode === '100644' || mode === '100755'
  for (let i = 0; i < parts.length; i += 2) {
    const match = /^:(\d{6}) (\d{6}) ([0-9a-f]{40}) ([0-9a-f]{40}) ([AMD])$/.exec(parts[i])
    requireMatch(match, 'Unexpected Git diff entry.')
    const [, oldMode, newMode, before, after, type] = match
    const path = parts[i + 1]
    requireMatch(path && !files.has(path), 'Empty or duplicate Git path.')
    requireMatch((type === 'A' ? oldMode === '000000' && before === zero : regular(oldMode) && before !== zero)
      && (type === 'D' ? newMode === '000000' && after === zero : regular(newMode) && after !== zero)
      && before !== after, 'Unsupported file type or mode-only change.')
    const status = { A: 'added', D: 'removed', M: 'modified' }[type]
    files.set(path, [status, path, type === 'A' ? '' : before, type === 'D' ? '' : after, ''].join('\0'))
  }
  const hash = createHash('sha256')
  const paths = [...files.keys()].sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)))
  for (const path of paths) hash.update(files.get(path))
  return hash.digest('hex')
}

function verify(args) {
  const [url, author, head, expectedRecord] = args
  const link = permalink.exec(url)
  requireMatch((args.length === 3 || args.length === 4) && link && !['.', '..'].includes(link[2])
    && /^[A-Za-z0-9][A-Za-z0-9-]*(?:\[bot\])?$/.test(author) && oid.test(head)
    && (expectedRecord === undefined || /^[a-f0-9]{64}$/.test(expectedRecord)),
    'Usage: node scripts/verify-review.mjs <github-review-url> <expected-author> <expected-head> [expected-record-sha256]')
  const [, owner, name, number, id] = link
  const repo = owner + '/' + name
  const { body, submitted, pr } = readReview(url, repo, number, id, author, head)
  const split = body.lastIndexOf('\n\n')
  const receipt = marker.exec(body.slice(split + 2))
  const text = body.slice(0, split)
  requireMatch(split > 0 && receipt && !text.includes('<!-- gents-review-'), 'Missing or ambiguous review receipt.')
  const [, base, reviewed, record, files, digest] = receipt
  requireMatch(reviewed === head && oid.test(base), 'Unexpected receipt revision.')
  requireMatch(createHash('sha256').update(text).digest('hex') === digest, 'Review body digest mismatch.')
  requireMatch(expectedRecord === undefined || expectedRecord === record, 'Local record digest mismatch.')

  const git = (...args) => run('git', ['--no-replace-objects', '--no-lazy-fetch', ...args],
    'Check Git support for --no-lazy-fetch and fetch the history of ' + repo + ' refs/heads/'
      + pr.baseRefName + ' and refs/pull/' + number + '/head before retrying.')
  requireMatch(git('merge-base', '--all', pr.baseRefOid, head).trim() === base,
    'Receipt base is not the unique merge base of the pull request.')
  const raw = git('diff-tree', '--no-commit-id', '-r', '--no-renames', '--raw', '--no-abbrev', '-z',
    '--no-ext-diff', '--no-textconv', '--ignore-submodules=none', base, head, '--')
  requireMatch(changedFiles(raw) === files, 'Changed file digest mismatch.')
  console.log('GitHub review by ' + author + ' submitted ' + submitted)
  console.log('Matched the review body and changed paths, statuses and blobs for ' + base + '..' + head)
  console.log((expectedRecord ? 'Matched supplied record digest ' : 'Reported record digest (not independently checked) ') + record)
  console.log('These checks exclude inline comments, private record contents and cryptographic authorship.')
}

try {
  verify(process.argv.slice(2))
} catch (error) {
  console.error(error.message)
  process.exitCode = 1
}
