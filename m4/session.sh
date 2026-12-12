#!/bin/sh
set -eu
test "$PWD" = /fixture
links=$(ip -o link show up)
test -z "$links"
test ! -e /home
test ! -w /fixture
test -w /fixture/.forgecrade

cli=apps/local/dist/cli.js
node "$cli" seed >/dev/null
if printf '%s\n' '{"turns":0}' | node "$cli" plan-start >/dev/null 2>&1; then exit 1; fi
test "$(node "$cli" plan-audit)" = '[]'
plan=$(printf '%s\n' '{"concurrency":2,"turns":5,"durationMs":300000}' | node "$cli" plan-start)
printf '%s\n' "$plan" | jq -e '.status == "awaiting_approval" and .turns == 5' >/dev/null
for action in pause resume; do
  key=$(node -p 'crypto.randomUUID()')
  printf '%s\n' "$plan" | jq --arg key "$key" --arg action "$action" \
    '{run:.seed.run,actor:"local-reviewer",key:$key,action:$action}' | node "$cli" plan-control >/dev/null
done
# Hold a real writer across the control CLI's busy timeout, then replay one request.
node --input-type=module - "$cli" <<'JS'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { DatabaseSync } from 'node:sqlite'

const db = new DatabaseSync('.forgecrade/state.sqlite')
const events = () => db.prepare('SELECT body FROM plan_events ORDER BY sequence').all()
const initial = events()
const run = JSON.parse(initial[0].body).run
const input = JSON.stringify({ run, actor: 'local-reviewer', action: 'cancel', key: randomUUID() })
const cancel = () => spawnSync(process.execPath, ['--no-warnings', process.argv[2], 'plan-control'], {
  input, encoding: 'utf8', timeout: 10000,
})
db.exec('BEGIN IMMEDIATE')
try {
  const busy = cancel()
  assert.equal(busy.status, 75)
  assert.equal(busy.stdout, '')
  const error = JSON.parse(busy.stderr)
  assert.equal(error.code, 'SQLITE_BUSY')
  assert.match(error.message, /same UUID/)
} finally {
  db.exec('ROLLBACK')
}
assert.deepEqual(events(), initial)
for (let i = 0; i < 2; i++) {
  const result = cancel()
  assert.equal(result.status, 0)
  assert.equal(JSON.parse(result.stdout).status, 'cancelled')
  assert.equal(events().length, initial.length + 1)
  assert.deepEqual(JSON.parse(events().at(-1).body).command, JSON.parse(input))
}
db.close()
console.log('SQLite writer contention and same-UUID cancellation retry verified')
JS
node "$cli" plan-audit | jq -e '[.[] | select(.kind=="controlled") | .command.action] == ["pause","resume","cancel"] and ([..|objects|has("pid")]|any|not)' >/dev/null
node "$cli" backup-check | jq -e '(.plan.status=="cancelled") and ([.runs[].status]==["awaiting_approval","paused","failed"])' >/dev/null
echo 'Isolated CLI, plan audit and SQLite restore verified'
if [ "${1:-}" != --demo ]; then
  node --test apps/local/dist/tests/plan.test.js apps/local/dist/tests/durability.test.js
fi
