// Load the Page declarations without its imports or host registration. Helpers
// shared by the model and UI can then be tested without React or a browser.
import { readFile } from 'node:fs/promises'

const source = await readFile(new URL('../pages/bench/page.js', import.meta.url), 'utf8')
const start = source.indexOf('// ---- logic:')
const end = source.indexOf('export default {')
if (start < 0 || end < start) throw new Error('pages/bench/page.js lost its logic markers')
const logic = source.slice(start, end)
export const bench = await import(`data:text/javascript;base64,${Buffer.from(logic).toString('base64')}`)
export const pageSource = source
