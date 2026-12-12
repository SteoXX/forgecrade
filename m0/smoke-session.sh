#!/bin/sh
set -eu
umask 077

t3() { /runtime/t3 "$@" --base-dir /fixture/state; }
server_pid=''
stop_server() {
  if [ -n "$server_pid" ]; then
    kill "$server_pid" 2>/dev/null || true
    wait "$server_pid" || true
    server_pid=''
  fi
}
trap stop_server EXIT

start_server() {
  /runtime/t3 serve --base-dir /fixture/state --mode=desktop --host=127.0.0.1 --port=38241 --no-browser >/fixture/t3-server.log 2>&1 &
  server_pid=$!
  for attempt in $(seq 1 32); do
    if curl --max-time 1 -fsS http://127.0.0.1:38241/ >/dev/null 2>&1; then return; fi
    if ! kill -0 "$server_pid" 2>/dev/null; then break; fi
    sleep 1
  done
  echo 'T3 server failed to become ready' >&2
  exit 1
}

restart_server() {
  stopped_pid=$server_pid
  stop_server
  if kill -0 "$stopped_pid" 2>/dev/null || curl --max-time 1 -fsS http://127.0.0.1:38241/ >/dev/null 2>&1; then
    echo 'Expected the original server and endpoint to stop' >&2
    exit 1
  fi
  echo 'Original server exited and endpoint disconnected'
  start_server
  test "$server_pid" != "$stopped_pid"
}

# Check the isolated process and network context before starting the server or a thread.
test "$HOME" = '/fixture'
test ! -e /home
node --version
links=$(ip -o link show)
routes=$(ip route show)
test "$(printf '%s\n' "$links" | wc -l)" -eq 1
test -z "$routes"
test ! -L /fixture/state && test ! -L /fixture/state/userdata
test "$(command -v codex)" = '/fixture/bin/codex'

version=$(/runtime/t3 --version)
test "$version" = 't3 v0.1.16'
printf '%s\n' "$version"
t3 thread start --help | grep -q -- '--worktree'
t3 thread show --help >/fixture/show-help
grep -q -- '--json' /fixture/show-help
t3 workflow start --help | grep -q -- '--key'
echo 'Public help exposes thread start/show and workflow start --key'

mkdir -m 700 /fixture/xdg

if [ "${1:-}" = '--extended' ]; then
  start_server
  t3 workflow list >/fixture/workflow-result 2>&1 || true
  grep -q 'Workflows are off' /fixture/workflow-result
  /bin/sh /m0/smoke-extended.sh
  exit 0
fi

if [ "${1:-}" = '--task' ]; then
  start_server
  node /m0/smoke-task.js register
  t3 project add /fixture/repo --title 'forgecrade synthetic M2' >/dev/null
  node /m0/smoke-task.js dispatch
  restart_server
  node /m0/smoke-task.js recover
  exit 0
fi

git init -q -b main /fixture/repo
printf 'Synthetic repository for forgecrade M0.\n' >/fixture/repo/README.md
git -C /fixture/repo add README.md
git -C /fixture/repo -c core.hooksPath=/dev/null -c user.email=fixture@example.invalid \
  -c user.name=Fixture commit -qm seed
start_server
t3 project add /fixture/repo --title 'forgecrade synthetic M0' >/dev/null
t3 workflow list >/fixture/workflow-result 2>&1 || true
grep -q 'Workflows are off' /fixture/workflow-result
echo 'Workflow Labs disabled'

node /m0/check.mjs start
echo 'Launch receipt discarded. No event stream subscribed.'
for attempt in $(seq 1 10); do
  if node /m0/check.mjs verify >/fixture/before.json 2>/fixture/verify-error; then break; fi
  sleep 1
done
if [ ! -s /fixture/before.json ]; then
  cat /fixture/verify-error >&2
  exit 1
fi

# Read-only public responses for the M1 contract check. These files stay inside the
# disposable fixture and contain no server discovery or pairing information.
capture_contract() {
  thread=$(jq -er '.threadId' /fixture/before.json)
  t3 thread list --project /fixture/repo --json >"/fixture/$1-list.json"
  t3 thread show "$thread" --json >"/fixture/$1-show.json"
}
if [ "${1:-}" = '--contract' ]; then
  printf '%s' "$version" >/fixture/version
  t3 thread list --help >/fixture/list-help
  capture_contract before
fi

restart_server
if [ "${1:-}" = '--contract' ]; then capture_contract after; fi
node /m0/check.mjs verify >/fixture/after.json
cmp /fixture/before.json /fixture/after.json
if node /m0/check.mjs start >/fixture/duplicate-result 2>&1; then
  echo 'Expected repeated launch to fail' >&2
  exit 1
fi
grep -q EEXIST /fixture/duplicate-result
node /m0/check.mjs verify >/fixture/after-duplicate.json
cmp /fixture/after.json /fixture/after-duplicate.json
echo 'Restart verified: same T3 project, thread, run, worktree and base SHA, no pending requests'
echo 'Repeated launch blocked: one task, one observed peer turn, one exclusive write, original repo clean'

if [ "${1:-}" != '--labs' ]; then exit 0; fi

stop_server
mkdir -p /fixture/state/workflows
workflow_sha=3a15f23cdfdec8d9b5e005da548038c185306e193f0f2f2fe038c99eb82a2520
printf '%s  %s\n' "$workflow_sha" /m0/fixture-workflow.ts | sha256sum --check --status
cp /m0/fixture-workflow.ts /fixture/state/workflows/forgecrade-m0.ts
printf '%s\n' '{"workflowsEnabled":true}' >/fixture/state/userdata/settings.json
start_server

thread_id=$(jq -er '.threadId | select(test("^mcp:[a-f0-9-]{36}$"))' /fixture/after.json)
payload=$(jq -cn --arg id "$thread_id" '{threadId: $id}')
t3 workflow start forgecrade-m0 --key fixture-review --input "$payload" --json >/fixture/flow-start.json
flow_id=$(jq -er '.run.runId | select(test("^[a-f0-9]{32}$"))' /fixture/flow-start.json)
wait_for_flow() {
  expected_state=$1
  for attempt in $(seq 1 10); do
    t3 workflow show "$flow_id" --json >/fixture/flow-observed.json
    if jq -e --arg s "$expected_state" '.run.status == $s' /fixture/flow-observed.json >/dev/null; then
      return
    fi
    sleep 1
  done
  echo "Expected workflow state $expected_state" >&2
  exit 1
}
wait_for_flow waiting
jq -ce '.steps[] | select(.name == "snapshot" and .status == "completed" and .attempts == 1)'   /fixture/flow-observed.json >/fixture/checkpoint-before.json
t3 workflow questions --json >/fixture/pending-before.json
jq -e --arg id "$flow_id"   'length == 1 and .[0].runId == $id and .[0].name == "review"' /fixture/pending-before.json >/dev/null

restart_server
wait_for_flow waiting
t3 workflow questions --json >/fixture/pending-after.json
cmp /fixture/pending-before.json /fixture/pending-after.json
t3 workflow start forgecrade-m0 --key fixture-review --input "$payload" --json   | jq -e --arg id "$flow_id" '.run.runId == $id' >/dev/null
t3 workflow list --json | jq -e --arg id "$flow_id" 'length == 1 and .[0].runId == $id' >/dev/null
echo 'Labs restart verified: identical pending question and workflow ID, including retry with same key'

t3 workflow signal '{"choice":"Record"}' --run "$flow_id" --wait review --id fixture-review-decision >/dev/null
wait_for_flow completed
jq -e --arg id "$thread_id" '.run.result == {evidence: $id, approved: true}' /fixture/flow-observed.json >/dev/null
jq -ce '.steps[] | select(.name == "snapshot")' /fixture/flow-observed.json >/fixture/checkpoint-after.json
cmp /fixture/checkpoint-before.json /fixture/checkpoint-after.json
t3 workflow questions --json | jq -e '. == []' >/dev/null
node /m0/check.mjs verify >/fixture/after-labs.json
cmp /fixture/after.json /fixture/after-labs.json
echo 'Synthetic decision confirmed: same checkpoint, same isolated task and write count'

# A distinct control workflow with no agent or file effects tests cancellation.
previous_flow=$flow_id
t3 workflow cancel --help | grep -q -- '--reason'
t3 workflow start forgecrade-m0 --key fixture-cancel --input "$payload" --json >/fixture/control.json
flow_id=$(jq -er '.run.runId | select(test("^[a-f0-9]{32}$"))' /fixture/control.json)
test "$flow_id" != "$previous_flow"
wait_for_flow waiting
t3 workflow cancel "$flow_id" --reason 'Synthetic M0 cancel' >/dev/null
t3 workflow show "$flow_id" --json | jq -e '.run.status == "cancelled" or .run.status == "canceled"' >/dev/null
t3 workflow questions --json | jq -e '. == []' >/dev/null
node /m0/check.mjs verify >/fixture/after-cancel.json
cmp /fixture/after.json /fixture/after-cancel.json
echo 'Separate control workflow cancelled while waiting, original thread unchanged'
