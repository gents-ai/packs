// Loads the pure part of the page (between its logic and view markers) as
// a module, so the tests run it without a browser or the SDK.
import { readFile } from 'node:fs/promises'

const source = await readFile(new URL('../pages/reviewer/page.jsx', import.meta.url), 'utf8')
const start = source.indexOf('// ---- logic:')
const end = source.indexOf('// ---- view ----')
if (start < 0 || end < start) throw new Error('page.jsx lost its logic markers')
const logic = source.slice(start, end)
export const page = await import(`data:text/javascript;base64,${Buffer.from(logic).toString('base64')}`)
