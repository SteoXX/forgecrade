# Atlas Toy task

The application owns the private state directory and opens the primary
ForgeCrade SQLite journal. Bind `TaskService` to its `toy` child.
`TaskService::command` registers the synthetic repository, queues an exact
base SHA, or records a decision. A queued task advances via
`TaskService::recover`, which also handles interrupted runs. Reading the
historical journal requires neither Git nor the worktree.

The fixture uses the legacy layout `toy/repo`, a single linked checkout under
`toy/state/worktrees/repo`, and `toy/receipt.json`. Git reads and writes remain
inside that fixture, which has no remotes. The peer creates one regular
`evidence.txt` with fixed synthetic bytes. A separate read-only stage inspects
those bytes in Rust, without executing repository code. The resulting Git
diff and its SHA-256 are checked again before the decision. An approval
records the result in SQLite and leaves the original checkout, index and
main ref untouched.

The desktop peer requires the fixed Git executable on Linux or macOS and a
filesystem with the link and metadata checks used to validate fixture
evidence. The Windows path exposes historical journal reads. Execution
requires native equivalent evidence identity checks before it can be enabled.
Imported T3 activity remains visible, and uncertain T3 work is unavailable
for recovery through this synthetic peer. The shared T3 adapter does not
qualify the fixture's branch, runtime model and old receipt protocol.

Run `cargo test --locked -p forgecrade-task` for the real Git and SQLite
fixture tests and the read-only compatibility check. The diff oracle was
recorded from the compiled legacy `ToyPeer` and `TaskService` at commit
`204c451cc65299db1721692c6fab1f063d06cfd9` using an isolated temporary journal
and Git repository. It requires the Git
executable on Linux or macOS. No GitHub, service, inference provider or
workspace project is used.
