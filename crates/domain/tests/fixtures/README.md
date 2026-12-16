# Recorded legacy project oracle

These fixtures were generated from the compiled TypeScript at commit
`204c451cc65299db1721692c6fab1f063d06cfd9`. All IDs, hashes, source text and
clock values are synthetic. `cargo test -p forgecrade-domain` compares the Rust
replay at 79 journal prefixes, 40 scheduler observations, 43 rejected actions,
368 planner inputs and 48 formatting vectors. Neither Cargo nor the desktop app
requires the legacy toolchain to use these fixtures.

Each accepted history stores the original SQLite event envelope and the SHA-256
of the legacy projection after every prefix, beginning with the registration
alone. Object keys are sorted recursively before hashing. Array order, UTF-8
string bytes, absent fields and explicit nulls remain significant. A planner's
canonical context and proposal digests remain part of the recorded events and
are verified by replay independently of the projection comparison.

To check the oracle against the baseline, build that commit in an isolated
checkout with `pnpm install --frozen-lockfile` and `pnpm compile:node`. Run the
following historical checker from that checkout with the fixture directory as
its only data input. It uses no repository credentials or network provider.
Save as a temporary `verify-domain-corpus.mjs` next to the legacy
`package.json` before invoking `node verify-domain-corpus.mjs /path/to/fixtures`.

```js
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { ProjectEvent } from './packages/contracts/dist/index.js'
import { formatExample, plannerInput, projectState, readyTasks } from './packages/domain/dist/index.js'

const lines = (name) =>
  readFileSync(join(process.argv[2], name), 'utf8').trimEnd().split('\n').map(JSON.parse)
const sorted = (value) => {
  if (Array.isArray(value)) return value.map(sorted)
  if (value && typeof value === 'object')
    return Object.fromEntries(Object.keys(value).sort().map((key) => [key, sorted(value[key])]))
  return value
}
const hash = (value) => createHash('sha256').update(JSON.stringify(sorted(value))).digest('hex')
const [{ entry }, ...histories] = lines('project-histories.ndjson')
for (const history of histories) {
  const events = history.events.map((event) => ProjectEvent.parse(event))
  for (const [prefix, digest] of history.hashes.entries())
    assert.equal(hash(projectState(entry, events.slice(0, prefix))), digest, history.name)
  for (const { prefix, jobs } of history.schedules)
    assert.deepEqual(readyTasks(projectState(entry, events.slice(0, prefix)).runs[0]), jobs)
}
for (const item of lines('project-rejections.ndjson')) {
  const history = histories.find(({ name }) => name === item.history)
  if (item.status === 'wire') assert.throws(() => ProjectEvent.parse(item.event), item.label)
  else {
    const event = ProjectEvent.parse(item.event)
    assert.throws(() => projectState(entry, [...history.events.slice(0, item.prefix), event]), item.label)
  }
}
for (const { operations, input, expected } of lines('text-formatting.ndjson'))
  assert.equal(formatExample(operations, input), expected)
for (const { version, request, criteria, expected } of lines('planner-inputs.ndjson'))
  assert.deepEqual(plannerInput({ request, criteria, question: '', answers: [], planning: { version } }), expected)
```
