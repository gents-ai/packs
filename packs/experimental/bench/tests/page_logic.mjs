// Loads the pure logic and client-adapter section of pages/bench/page.js so
// Node's built-in test runner can test it without a browser or the SDK.
import { readFile } from 'node:fs/promises'

const source = await readFile(new URL('../pages/bench/page.js', import.meta.url), 'utf8')
const start = source.indexOf('// ---- logic:')
const end = source.indexOf('// ---- view ----')
if (start < 0 || end < start) throw new Error('pages/bench/page.js lost its logic markers')
const logic = source.slice(start, end)
export const bench = await import(`data:text/javascript;base64,${Buffer.from(logic).toString('base64')}`)
export const pageSource = source
