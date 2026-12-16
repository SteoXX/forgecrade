import { formatExample } from '@forgecrade/domain'
import type { TextSelection } from '@forgecrade/contracts'

// A deliberately small proof language. Other suites may pass normally, but
// their failure cannot grant a writer another turn. Never evaluate provider text.
function literals(source: string, file: string) {
  const tokens =
    source.match(/'(?:[^'\\\r\n]|\\[nrt])*'|"(?:[^"\\\r\n]|\\[nrt])*"|[a-zA-Z]+|=>|[^\s]/g) ?? []
  let i = 0
  function take(value: string) {
    if (tokens[i] !== value) return false
    i++
    return true
  }
  function need(value: string) {
    if (!take(value)) throw new Error('Unsupported assertion')
  }
  function literal(): string {
    const value = tokens[i++] ?? ''
    if (!/^(?:'[^']*'|"[^"]*")$/.test(value) || value.length > 258)
      throw new Error('Expected literal')
    return value
      .slice(1, -1)
      .replace(/\\[nrt]/g, (s) => (s === '\\n' ? '\n' : s === '\\r' ? '\r' : '\t'))
  }
  for (const [name, path] of [
    ['test', 'node:test'],
    ['assert', 'node:assert/strict'],
    ['format', './' + file],
  ] as const) {
    need('import')
    if (name === 'format') need('{')
    need(name)
    if (name === 'format') need('}')
    need('from')
    if (literal() !== path) throw new Error('Unsupported import')
    take(';')
  }
  const cases: { input: string; expected: string }[] = []
  while (i < tokens.length) {
    if (cases.length >= 16) throw new Error('Too many cases')
    need('test')
    need('(')
    literal()
    need(',')
    need('(')
    need(')')
    need('=>')
    const block = take('{')
    let value: string | undefined
    if (block && take('const')) {
      need('value')
      need('=')
      value = literal()
      take(';')
    }
    need('assert')
    need('.')
    need('equal')
    need('(')
    need('format')
    need('(')
    const input = value ?? literal()
    if (value !== undefined) need('value')
    need(')')
    need(',')
    const expected = literal()
    need(')')
    if (block) {
      take(';')
      need('}')
    }
    need(')')
    take(';')
    cases.push({ input, expected })
  }
  return cases
}

export function disputedInputs(selection: TextSelection, suite: string) {
  try {
    const rows = literals(suite, selection.files[0] ?? '')
    if (rows.some((row) => formatExample(selection.operations, row.input) !== row.expected))
      return rows.map((row) => row.input)
  } catch {
    // Unknown code or an unsupported assertion is not evidence against the test.
  }
  return undefined
}

export function correctedSuite(selection: TextSelection, previous: string, next: string) {
  const before = disputedInputs(selection, previous)
  if (!before) return false
  try {
    const rows = literals(next, selection.files[0] ?? '')
    return (
      rows.length === before.length &&
      rows.every(
        (row, i) =>
          row.input === before[i] &&
          row.expected === formatExample(selection.operations, row.input),
      )
    )
  } catch {
    return false
  }
}
