#!/bin/sh
set -eu
phase='setup'
report_result() {
  result=$?
  if [ "$result" -ne 0 ]; then
    echo "Extended T3 fixture failed during $phase" >&2
  fi
}
trap report_result EXIT

t3() { /runtime/t3 "$@" --base-dir /fixture/state; }
fixture=/fixture/ext-repo
checkpoints=/fixture/ext-checkpoints
mkdir -m 700 "$checkpoints"
git init -q -b main "$fixture"
git -C "$fixture" -c core.hooksPath=/dev/null -c user.email=fixture@example.invalid \
  -c user.name=Fixture commit --allow-empty -qm 'Synthetic parallel base'
base=$(git -C "$fixture" rev-parse HEAD)
t3 project add "$fixture" --title 'forgecrade extended synthetic M0' >/dev/null

start() {
  t3 thread start "$fixture" "Synthetic M0 task $1" --title "m0-$1" \
    --provider codex --model gpt-5.2 --worktree "$2" --branch "factory/m0/$1" --json
}

snapshot() {
  rows=$(t3 thread list --project "$fixture" --json)
  thread_id=$(printf '%s' "$rows" | jq -er --arg name "m0-$1" \
    '[.[] | select(.title == $name)] | select(length == 1) | .[0].threadId | select(test("^mcp:[a-f0-9-]{36}$"))')
  t3 thread show "$thread_id" --json >"/fixture/$1-observed.json"
  jq -e --arg id "$thread_id" --arg name "m0-$1" \
    '.thread.threadId == $id and .thread.title == $name' "/fixture/$1-observed.json" >/dev/null
}

wait_for_thread() {
  for attempt in $(seq 1 32); do
    snapshot "$1"
    observed=$(jq -er '.thread.status' "/fixture/$1-observed.json")
    if [ "$observed" = "$2" ]; then
      return
    fi
    sleep 0.5
  done
  echo "Expected T3 to report $2 for $1" >&2
  exit 1
}

worktree() {
  jq -er --arg task "$1" \
    'select(.thread.status == "completed" and .thread.runCount == 1 and .error == null
            and .thread.pendingRequestCount == 0)
     | .thread.worktreePath | select(test("^/fixture/state/worktrees/ext-repo/factory-m0-" + $task + "-[a-f0-9]+$"))' \
    "/fixture/$1-observed.json"
}

check_git() {
  directory=$1
  expected=$2
  shift 2
  actual=$(git -C "$directory" "$@")
  test "$actual" = "$expected"
}

phase='starting first independent turn'
start parallel-a "$base" >/fixture/parallel-a.json
# Start the second thread while the first peer is at the barrier. A bounded
# wait lets the independence checks run even when T3 serializes the turns.
for attempt in $(seq 1 36); do
  if test -s "$checkpoints/parallel-a"; then break; fi
  sleep 0.25
done
test -s "$checkpoints/parallel-a"
phase='starting second independent turn'
start parallel-b "$base" >/fixture/parallel-b.json
phase='observing independent turns'
wait_for_thread parallel-a completed
wait_for_thread parallel-b completed

phase='checking first worktree snapshot'
worktree_a=$(worktree parallel-a)
phase='checking second worktree snapshot'
worktree_b=$(worktree parallel-b)
phase='comparing worktrees and artifacts'
test "$worktree_a" != "$worktree_b"
check_git "$worktree_a" "$base" rev-parse HEAD
check_git "$worktree_b" "$base" rev-parse HEAD
check_git "$worktree_a" 'factory/m0/parallel-a' branch --show-current
check_git "$worktree_b" 'factory/m0/parallel-b' branch --show-current
test -s "$checkpoints/parallel-a"
test -s "$checkpoints/parallel-b"
peer_a=$(cat "$checkpoints/parallel-a")
peer_b=$(cat "$checkpoints/parallel-b")
test "$peer_a" != "$peer_b"
cmp "$worktree_a/evidence.txt" "$worktree_b/evidence.txt"
echo 'Two independent turns completed in distinct worktrees from the same base SHA'
if test -s "$checkpoints/parallel-a.overlap" || test -s "$checkpoints/parallel-b.overlap"; then
  echo 'Both provider turns were active at the barrier'
else
  echo 'Provider turn overlap was not observed within the fixture window' >&2
  exit 1
fi

phase='preparing exact producer commit'
git -C "$worktree_a" add evidence.txt
git -C "$worktree_a" -c core.hooksPath=/dev/null -c user.email=fixture@example.invalid \
  -c user.name=Fixture commit -qm 'Synthetic producer evidence'
selected=$(git -C "$worktree_a" rev-parse HEAD)
test "$selected" != "$base"
check_git "$worktree_a" "$base" rev-parse HEAD^
printf '%s\n' "$selected" >/fixture/ext-selected-sha
phase='starting dependent review'
start review "$selected" >/fixture/review.json
wait_for_thread review completed
phase='checking read-only dependent review'
review_tree=$(worktree review)
check_git "$review_tree" "$selected" rev-parse HEAD
check_git "$review_tree" '' status --porcelain
test -s "$checkpoints/review"
cmp "$worktree_a/evidence.txt" "$review_tree/evidence.txt"
echo 'Dependent review verified the exact producer commit and its artifact'

phase='testing provider failure'
start fault "$base" >/fixture/fault.json
wait_for_thread fault failed
phase='checking the exact failed worktree and original repo'
node /m0/check.mjs verify-fault "$base"
check_git "$fixture" "$base" rev-parse HEAD
check_git "$fixture" '' status --porcelain
echo 'Synthetic provider failure persisted with one run, clean worktree at base SHA and no artifact'
