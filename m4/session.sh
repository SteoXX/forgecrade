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
for action in pause resume cancel; do
  key=$(node -p 'crypto.randomUUID()')
  printf '%s\n' "$plan" | jq --arg key "$key" --arg action "$action" \
    '{run:.seed.run,actor:"local-reviewer",key:$key,action:$action}' | node "$cli" plan-control >/dev/null
done
node "$cli" plan-audit | jq -e '[.[] | select(.kind=="controlled") | .command.action] == ["pause","resume","cancel"] and ([..|objects|has("pid")]|any|not)' >/dev/null
node "$cli" backup-check | jq -e '(.plan.status=="cancelled") and ([.runs[].status]==["awaiting_approval","paused","failed"])' >/dev/null
echo 'Isolated CLI, plan audit and SQLite restore verified'
if [ "${1:-}" != --demo ]; then
  node --test apps/local/dist/tests/plan.test.js apps/local/dist/tests/durability.test.js
fi
